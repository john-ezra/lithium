//! The updates page, whose rules are the client library's ([`lithium_client::settings::Updates`]): each machine's
//! version and release channel, switched here, and a check for a newer release. The desktop app installs nothing yet,
//! so the page offers no install and says what `lithium update` does instead.
//!
//! Its model is the app's one holder of what is known of updates, kept as a global, so that the check at startup and
//! the page's notice of what it found read the same rows the page shows. The check at startup runs once, a while after
//! the app opens, where Settings > Updates has it on, as the terminal interface's does; it never installs or restarts
//! anything, and its finding shows on the page until the user looks at Updates.

use super::{DesktopFit, Line};
use crate::daemons::Daemons;
use crate::preferences;
use gpui::{App, BorrowAppContext, Global};
use lithium_client::client::{Client, Outcome, Snapshot, Ticket};
use lithium_client::data::{Member, ReleaseAction};
use lithium_client::link::Outage;
use lithium_client::revision::Revision;
use lithium_client::settings::{Manage, Releases, STARTUP_CHECK_AFTER};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Manage(Manage),
    StartupChecks,
}

impl From<Manage> for super::Act {
    fn from(manage: Manage) -> Self {
        super::Act::Updates(Act::Manage(manage))
    }
}

impl Act {
    pub fn does(self) -> &'static str {
        match self {
            Act::Manage(_) => "choose",
            Act::StartupChecks => "toggle",
        }
    }
}

#[derive(Default)]
struct Updates {
    model: lithium_client::settings::Updates<Ticket>,
}

impl Global for Updates {}

/// What the page asks, through the client, and what it reads of the snapshot.
struct Releasing<'a> {
    client: &'a Client,
    snapshot: &'a Snapshot,
}

impl Releases for Releasing<'_> {
    type Ticket = Ticket;

    fn manage_release(&mut self, machine: Option<String>, action: ReleaseAction) -> Ticket {
        self.client.manage_release(machine, action)
    }

    fn list_machines(&mut self) -> Ticket {
        self.client.list_machines()
    }

    fn stop_hearing(&mut self, ticket: Ticket) {
        self.client.stop_hearing(ticket);
    }

    /// Never asked, as the page offers no install.
    fn reopen(&mut self) {}

    fn group_told(&mut self) -> Revision {
        self.snapshot.group_told().0
    }

    fn members(&mut self) -> Option<Vec<Member>> {
        self.snapshot.machines_listed().map(|group| group.members)
    }

    fn apart(&mut self) -> Vec<String> {
        let machines = self.snapshot.machines().into_iter();
        let apart = machines
            .filter(|state| matches!(state.down.as_ref().map(|down| down.outage), Some(Outage::Older | Outage::Newer)));
        apart.map(|state| state.name).collect()
    }
}

/// Made as Settings is, and the check at startup put in hand, unless the app takes the place of one an update
/// replaced, which has just been updated.
pub fn start(cx: &mut App) {
    cx.set_global(Updates::default());
    if crate::reopen::resumes(cx) {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(STARTUP_CHECK_AFTER).await;
        cx.update(|cx| {
            // Read again, as another app on this machine may have changed it since.
            preferences::read_again(cx);
            if preferences::checks_updates_on_startup(cx) {
                with(cx, |model, releasing| model.check_on_startup(releasing));
            }
        })
    })
    .detach();
}

/// Runs `ask` with what the page asks through, once the client has started.
fn with(cx: &mut App, ask: impl FnOnce(&mut lithium_client::settings::Updates<Ticket>, &mut Releasing)) {
    cx.update_global::<Updates, _>(|updates, cx| {
        let daemons = Daemons::global(cx);
        if let Some(client) = daemons.client() {
            let snapshot = daemons.snapshot();
            ask(&mut updates.model, &mut Releasing { client, snapshot });
        }
    });
}

pub fn lines(cx: &App) -> Vec<Line> {
    let startup = (super::Act::Updates(Act::StartupChecks), preferences::checks_updates_on_startup(cx));
    let mut lines = cx.global::<Updates>().model.lines(&DesktopFit, false, false, startup);
    lines.push(Line::Said(
        "The desktop app does not install updates yet. lithium update upgrades this machine from its channel, and \
         asks before restarting the daemon."
            .to_owned(),
    ));
    lines
}

/// How many machines the check at startup found an update for, until the user looks at Updates.
pub fn found(cx: &App) -> usize {
    cx.global::<Updates>().model.unseen()
}

/// The page opens: what the check at startup found is looked at, and else the versions are read, where nothing is
/// under way.
pub fn entered(cx: &mut App) {
    with(cx, |model, releasing| {
        model.review();
        if model.refresh_on_entry() {
            model.run(Manage::Refresh, releasing);
        }
    });
}

/// Opened by its own key: every machine is checked for a newer release, unless the check at startup found some,
/// which the page then shows.
pub fn opened(cx: &mut App) {
    let reviewing = found(cx) > 0;
    with(cx, |model, releasing| {
        model.review();
        if !reviewing {
            model.look(releasing);
        }
    });
}

pub fn act(act: Act, cx: &mut App) -> Option<String> {
    match act {
        Act::Manage(manage) => {
            with(cx, |model, releasing| model.run(manage, releasing));
            None
        }
        Act::StartupChecks => (!preferences::toggle_startup_checks(cx))
            .then(|| "Could not save startup checks. The setting is unchanged.".to_owned()),
    }
}

/// What came of something the page asked, which shows on its rows.
pub fn answered(ticket: Ticket, outcome: &Outcome, cx: &mut App) {
    let response = match outcome {
        Outcome::Response(response) => Some(response),
        Outcome::Dropped | Outcome::NotSent(_) | Outcome::Ended => None,
        Outcome::Taken | Outcome::Sent(_) | Outcome::Draft(_) => return,
    };
    with(cx, |model, releasing| _ = model.heard(ticket, response, releasing));
}

/// The group moved, which the rows follow while the page shows.
pub fn followed(showing: bool, cx: &mut App) {
    with(cx, |model, releasing| model.follow_group(releasing, showing));
}
