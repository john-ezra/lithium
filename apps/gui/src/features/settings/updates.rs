//! The updates page, whose rules are the client library's ([`lithium_client::settings::Updates`]): each machine's
//! version and release channel, switched here, a check for a newer release, and installing it, asked first, after
//! which the app replaces itself with the one installed here, as the terminal interface does.

use super::{DesktopFit, Line};
use crate::daemons::Daemons;
use crate::feature::Confirmation;
use crate::preferences;
use gpui::App;
use lithium_client::client::{Client, Outcome, Snapshot, Ticket};
use lithium_client::daemons::MachinesListed;
use lithium_client::data::ReleaseAction;
use lithium_client::link::Outage;
use lithium_client::revision::Revision;
use lithium_client::settings::{Manage, Releases, Scope};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Manage(Manage),
    /// Which machines are checked for updates as the app opens, none where it checks nothing.
    StartupCheck(Option<Scope>),
}

impl From<Manage> for super::Act {
    fn from(manage: Manage) -> Self {
        super::Act::Updates(Act::Manage(manage))
    }
}

impl Act {
    pub fn does(self) -> &'static str {
        match self {
            Act::Manage(action) => action.verb(),
            Act::StartupCheck(_) => "choose",
        }
    }
}

#[derive(Default)]
pub struct Updates {
    model: lithium_client::settings::Updates<Ticket>,
    /// How many machines the page was last told the check as the app opened found an update for.
    told: usize,
    /// The install asked about, of the row given or of every machine ready, until the user goes on.
    confirming: Option<Option<usize>>,
    /// Whether the rules asked for the app to be replaced with the one installed here.
    reopen: bool,
}

/// What the page asks, through the client, and what it reads of the snapshot.
struct Releasing<'a> {
    client: &'a Client,
    snapshot: &'a Snapshot,
    reopen: &'a mut bool,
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

    fn reopen(&mut self) {
        *self.reopen = true;
    }

    fn group_told(&mut self) -> Revision {
        self.snapshot.group_told().0
    }

    fn group(&mut self) -> Option<MachinesListed> {
        self.snapshot.machines_listed()
    }

    fn apart(&mut self) -> Vec<String> {
        let machines = self.snapshot.machines().into_iter();
        let apart = machines
            .filter(|state| matches!(state.down.as_ref().map(|down| down.outage), Some(Outage::Older | Outage::Newer)));
        apart.map(|state| state.name).collect()
    }
}

impl Updates {
    /// Runs `ask` with what the page asks through, once the client has started.
    fn with(&mut self, cx: &App, ask: impl FnOnce(&mut lithium_client::settings::Updates<Ticket>, &mut Releasing)) {
        let daemons = Daemons::global(cx);
        if let Some(client) = daemons.client() {
            let snapshot = daemons.snapshot();
            ask(&mut self.model, &mut Releasing { client, snapshot, reopen: &mut self.reopen });
        }
    }

    /// The confirmation shows which machines are selected, so the rows say they are ready, as they are again where the
    /// user backs out.
    pub fn lines(&self, cx: &App) -> Vec<Line> {
        let set_startup = |scope| super::Act::Updates(Act::StartupCheck(scope));
        self.model.lines(&DesktopFit, (preferences::startup_check(cx), set_startup))
    }

    pub fn detail_title(&self) -> Option<String> {
        self.model.detail_title().map(|name| crate::look::one_line(&name))
    }

    pub fn back(&mut self) -> Option<Manage> {
        self.model.back()
    }

    /// Whether the rules asked for the app to be replaced with the one installed here, once.
    pub fn reopen_asked(&mut self) -> bool {
        std::mem::take(&mut self.reopen)
    }

    /// What the app that takes this one's place is to say: which other machines were not updated.
    pub fn not_updated(&self) -> Vec<String> {
        self.model.not_updated()
    }

    /// Installing asks first, as the terminal interface does, with the machines it would update ready as it asks.
    pub fn confirm_install(&mut self, only: Option<usize>) -> Option<Confirmation> {
        self.model.select(only);
        let review = self.model.install_asked(only)?;
        self.confirming = Some(only);
        let mut asked = Confirmation::new(review.title.clone(), "", ["Cancel", "Update"]);
        asked.updates = Some(Box::new(review));
        Some(asked)
    }

    pub fn forget_asked(&mut self) {
        self.confirming = None;
    }

    /// The user went on with installing, which runs for the machines selected as the question was asked.
    pub fn confirmed(&mut self, cx: &App) {
        let Some(only) = self.confirming.take() else { return };
        if self.model.install_asked(only).is_some() {
            self.with(cx, |model, releasing| model.run(Manage::Install(only), releasing));
        }
    }

    /// The page opens: the versions are read again, and what the check as the app opened found is reviewed, its
    /// install marked, as the terminal interface's page does.
    pub fn entered(&mut self, cx: &App) -> Option<Manage> {
        let marked = self.model.review();
        self.with(cx, |model, releasing| model.run(Manage::Enter, releasing));
        marked
    }

    /// Opened by its own key: what the check as the app opened found is reviewed, and else every machine is checked
    /// for a newer release. The install to mark, where there is one.
    pub fn opened(&mut self, cx: &App) -> Option<Manage> {
        let marked = self.model.review();
        self.with(cx, |model, releasing| match marked {
            Some(_) => model.run(Manage::Enter, releasing),
            None => model.look(releasing),
        });
        marked
    }

    /// As the app opened: the machines the user chose are checked for a newer release, where they chose any.
    pub fn check_on_startup(&mut self, cx: &mut App) {
        if let Some(scope) = preferences::refresh_startup_check(cx) {
            self.with(cx, |model, releasing| model.check_on_startup(scope, releasing));
        }
    }

    /// The page of one other machine, as the machines page opens it.
    pub fn show_machine(&mut self, machine: String) {
        self.model.show_machine(machine);
    }

    /// How many machines the check as the app opened found an update for, where that moved since it was last told.
    pub fn found_moved(&mut self) -> Option<usize> {
        let found = self.model.unseen();
        (found != self.told).then(|| {
            self.told = found;
            found
        })
    }

    pub fn act(&mut self, act: Act, cx: &mut App) -> Option<String> {
        match act {
            Act::Manage(manage) => {
                self.with(cx, |model, releasing| model.run(manage, releasing));
                None
            }
            Act::StartupCheck(scope) => (!preferences::set_startup_check(scope, cx))
                .then(|| "Could not save startup checks. The setting is unchanged.".to_owned()),
        }
    }

    /// What came of something the page asked, which shows on its rows.
    pub fn answered(&mut self, ticket: Ticket, outcome: &Outcome, cx: &App) {
        let response = match outcome {
            Outcome::Response(response) => Some(response),
            Outcome::Dropped | Outcome::NotSent(_) | Outcome::Ended => None,
            Outcome::Taken | Outcome::Sent(_) | Outcome::Draft(_) => return,
        };
        self.with(cx, |model, releasing| _ = model.heard(ticket, response, releasing));
    }

    /// The group moved, which the rows follow while the page shows.
    pub fn followed(&mut self, showing: bool, cx: &App) {
        self.with(cx, |model, releasing| model.follow_group(releasing, showing));
    }
}
