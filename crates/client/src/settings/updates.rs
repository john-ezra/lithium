//! The updates page every app draws. Each machine follows its own channel and updates just the
//! packages it has installed. An offer that includes the daemon must explain the cost of restarting.
//! The apps ask through [`Releases`] and pass each answer to [`Updates::heard`].

use super::pages::Fit;
use super::{Line, Mark};
use crate::data::{Availability, Channel, Member, PackageVersion, ReleaseAction, ReleaseStatus, UpdateOffer};
use crate::response::Response;
use crate::response::machines::MachinesResponse;
use crate::revision::Revision;
use std::time::Duration;

/// All the packages in a selection, including any required companions.
pub fn package_versions(packages: &[PackageVersion]) -> String {
    packages
        .iter()
        .map(|p| {
            let name = match p.name.as_str() {
                "lithiumd" => "Daemon",
                "lithium" => "TUI",
                "lithium-gui" => "Desktop",
                name => name,
            };
            format!("{name} {}", p.version)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn summary(offer: &UpdateOffer) -> String {
    if offer.changes.is_empty() { offer.target.clone() } else { package_versions(&offer.changes) }
}

fn reopen(status: &ReleaseStatus) -> bool {
    if status.installed.is_empty() {
        status.running != crate::VERSION
    } else {
        crate::reopen::changed(&status.installed)
    }
}

/// What an app asks of the daemons for the updates page, and what it reads of them.
pub trait Releases {
    type Ticket: Copy + Eq;

    /// Asked of the machine named, or of this machine's daemon; heard as [`Updates::heard`].
    fn manage_release(&mut self, machine: Option<String>, action: ReleaseAction) -> Self::Ticket;
    fn list_machines(&mut self) -> Self::Ticket;
    fn stop_hearing(&mut self, ticket: Self::Ticket);
    /// The interface reopens as the newer one installed here.
    fn reopen(&mut self);
    /// Of the group as this machine's daemon last told it, which moves every time it tells it.
    fn group_told(&mut self) -> Revision;
    fn members(&mut self) -> Option<Vec<Member>>;
    /// The machines whose daemons speak another protocol than this interface, and so are up, though no daemon of
    /// this one's protocol holds a link to them and the group may say they are offline.
    fn apart(&mut self) -> Vec<String>;
}

/// Whether the member can be reached from here, or why not.
pub fn availability(member: &Member) -> Result<Availability, &'static str> {
    if member.off {
        Err("Switched off here")
    } else if !member.can_be_dialed() {
        Err("No address. Check “Can be reached by” there.")
    } else {
        Ok(member.availability())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manage {
    /// The page opens. No row offers it.
    Enter,
    Refresh,
    Machine(usize),
    All(Channel),
    Check(Option<usize>),
    Install(Option<usize>),
    Reopen,
}

pub struct Updates<T> {
    listing: Option<T>,
    group_check: bool,
    startup: Startup,
    /// The telling of the group the rows follow, and the machines then [`apart`].
    listed: (Revision, Vec<String>),
    rows: Vec<Row<T>>,
    error: Option<String>,
    local_last: bool,
}

#[derive(Default, PartialEq)]
enum Startup {
    #[default]
    Waiting,
    Checking,
    Done,
}

#[derive(PartialEq)]
enum CheckAfter {
    Status,
    ProtocolMismatch,
}

enum Outcome {
    /// Nothing newer is left to install.
    Current(String),
    /// It could not be asked, or could not answer.
    Failed(String),
    NotUpdated(String),
}

impl Outcome {
    fn said(&self) -> &str {
        match self {
            Self::Current(said) | Self::Failed(said) | Self::NotUpdated(said) => said,
        }
    }
}

struct Row<T> {
    machine: Option<String>,
    pending: Option<(T, ReleaseAction)>,
    /// Asks whether what the row shows is still so. The row goes on showing it until the answer.
    rereading: Option<T>,
    check_after: Option<CheckAfter>,
    selected: bool,
    /// Why an update left it as it was, until it is updated or found to have nothing newer.
    behind: Option<String>,
    result: Option<Outcome>,
    availability: Result<Availability, &'static str>,
    status: Option<ReleaseStatus>,
}

impl<T: Copy + Eq> Row<T> {
    fn ask(member: Option<&Member>, cx: &mut dyn Releases<Ticket = T>) -> Self {
        let mut row = Row {
            machine: member.map(|m| m.name.clone()),
            pending: None,
            rereading: None,
            check_after: None,
            selected: false,
            behind: None,
            result: None,
            availability: member.map_or(Ok(Availability::Online), |member| reached(member, &cx.apart())),
            status: None,
        };
        if row.can_ask() {
            row.send(ReleaseAction::Status, cx);
        }
        row
    }

    fn can_ask(&self) -> bool {
        matches!(self.availability, Ok(Availability::Online | Availability::Unknown))
    }

    // A direct retry can succeed even without a thread link. Only a change in availability
    // invalidates that evidence. A restart itself drops the link and must still be verified.
    fn observe(&mut self, now: Result<Availability, &'static str>, cx: &mut dyn Releases<Ticket = T>) {
        let was = std::mem::replace(&mut self.availability, now);
        if was == now || matches!(self.pending, Some((_, ReleaseAction::Install { .. }))) {
            return;
        }
        if !self.can_ask() || (now == Ok(Availability::Unknown) && self.ready()) {
            self.stop_asking(cx);
            self.status = None;
            self.selected = false;
            self.check_after = None;
        }
        if self.can_ask() && self.status.is_none() && self.pending.is_none() {
            self.send(ReleaseAction::Status, cx);
        }
    }

    fn check(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        match self.pending {
            Some((_, ReleaseAction::Status | ReleaseAction::Choose(_))) => self.check_after = Some(CheckAfter::Status),
            None if self.status.is_some() => self.send(ReleaseAction::Check, cx),
            None => {
                // The last check's answer is none to this one.
                self.result.take_if(|result| matches!(result, Outcome::Current(_)));
                if self.availability == Ok(Availability::Offline) {
                    self.check_after = Some(CheckAfter::ProtocolMismatch);
                }
            }
            _ => {}
        }
    }

    fn ready(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.update.is_some())
    }

    fn install(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        if let Some(status) = &self.status
            && let Some(update) = &status.update
        {
            self.send(update.install(), cx);
        }
    }

    fn stop_asking(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        let pending = self.pending.take().map(|(ticket, _)| ticket);
        for ticket in pending.into_iter().chain(self.rereading.take()) {
            cx.stop_hearing(ticket);
        }
    }

    /// The machine can have been updated from elsewhere since the row last heard from it. What a check found or an
    /// update did stays for as long as the versions it was said of do.
    fn reread(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        if !self.can_ask() || self.pending.is_some() || self.rereading.is_some() {
            return;
        }
        if self.status.is_some() {
            self.rereading = Some(cx.manage_release(self.machine.clone(), ReleaseAction::Status));
        } else {
            self.send(ReleaseAction::Status, cx);
        }
    }

    fn reread_as(&mut self, now: Result<&ReleaseStatus, String>) {
        self.rereading = None;
        let shown = |status: &ReleaseStatus| (status.running.clone(), status.installed.clone(), status.channel);
        match now {
            Ok(now) if self.status.as_ref().map(shown) == Some(shown(now)) => return,
            Ok(now) => (self.status, self.result, self.behind) = (Some(now.clone()), None, None),
            Err(why) => (self.status, self.result) = (None, Some(Outcome::Failed(why))),
        }
        self.selected = false;
    }

    /// Why an update of every machine goes on without this one. `None` where nothing newer is left to install on it.
    fn left_out(&self) -> Option<&'static str> {
        if self.pending.is_some() || self.check_after == Some(CheckAfter::Status) {
            return Some("still checking");
        }
        match (&self.result, &self.status) {
            (Some(Outcome::Current(_)), _) => None,
            _ if self.availability.is_err() => Some("not managed from here"),
            (_, None) if self.availability == Ok(Availability::Offline) => Some("offline"),
            (Some(Outcome::Failed(_)), _) => Some("check failed"),
            (Some(Outcome::NotUpdated(_)), _) => Some("update failed"),
            (None, Some(status)) if status.update.is_some() => Some("update just found"),
            (None, _) => Some("not checked"),
        }
    }

    fn send(&mut self, action: ReleaseAction, cx: &mut dyn Releases<Ticket = T>) {
        self.stop_asking(cx);
        let ticket = cx.manage_release(self.machine.clone(), action.clone());
        if let Some(status) = &mut self.status {
            status.update = None;
        }
        self.result = None;
        self.pending = Some((ticket, action));
    }
}

fn reached(member: &Member, apart: &[String]) -> Result<Availability, &'static str> {
    availability(member).map(|said| if apart.contains(&member.name) { Availability::Online } else { said })
}

impl<T> Default for Updates<T> {
    fn default() -> Self {
        Self {
            listing: None,
            group_check: false,
            startup: Startup::default(),
            listed: Default::default(),
            rows: Vec::new(),
            error: None,
            local_last: false,
        }
    }
}

/// How long after an interface opens it checks the group for updates, where the user chose that it does.
pub const STARTUP_CHECK_AFTER: Duration = Duration::from_secs(15);

/// What the page says of the machines the check as the interface opened found an update for, with `key`, which opens
/// Updates: in full, and in short where the full words do not fit.
pub fn found(machines: usize, key: &str) -> (String, String) {
    let full = match machines {
        1 => format!("Update available for 1 machine · {key}"),
        n => format!("Updates available for {n} machines · {key}"),
    };
    (full, format!("Updates ({machines}) · {key}"))
}

impl<T: Copy + Eq> Updates<T> {
    fn busy(&self) -> bool {
        self.listing.is_some() || self.rows.iter().any(|row| row.pending.is_some())
    }

    pub fn check_on_startup(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        if self.startup != Startup::Waiting {
            return;
        }
        self.startup = Startup::Checking;
        if self.rows.is_empty() {
            self.refresh(cx);
        }
        self.check_group(cx);
    }

    pub fn unseen(&self) -> usize {
        if self.startup == Startup::Checking { self.rows.iter().filter(|row| row.ready()).count() } else { 0 }
    }

    pub fn review(&mut self) -> Option<Manage> {
        let reviewing = self.unseen() > 0;
        if self.startup == Startup::Checking {
            // Include machines paired since startup when the user first opens Updates.
            self.listed = Default::default();
        }
        reviewing.then_some(Manage::Install((self.rows.len() == 1).then_some(0)))
    }

    // The rows outlive the page.
    fn enter(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        if self.rows.is_empty() || (self.error.is_some() && !self.busy()) {
            return self.refresh(cx);
        }
        if !self.installing()
            && let Some(members) = cx.members()
        {
            self.rows.retain(|row| {
                row.machine.as_ref().is_none_or(|name| members.iter().any(|member| &member.name == name))
            });
        }
        self.follow_group(cx, true);
        for row in &mut self.rows {
            row.reread(cx);
        }
    }

    pub fn look(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        if self.busy() {
            return;
        }
        self.startup = Startup::Done;
        self.refresh(cx);
        self.check_group(cx);
    }

    fn check_group(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        self.group_check = true;
        for row in &mut self.rows {
            row.check(cx);
        }
    }

    fn refresh(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        self.group_check = false;
        self.listed = (cx.group_told(), cx.apart());
        self.error = None;
        for row in &mut self.rows {
            row.stop_asking(cx);
        }
        self.rows = vec![Row::ask(None, cx)];
        self.listing = Some(cx.list_machines());
    }

    /// The other machines an update left as they were, whether it failed there or went on without them, for the
    /// interface that takes this one's place to say.
    pub fn not_updated(&self) -> Vec<String> {
        let behind = self.rows.iter().filter_map(|row| row.machine.as_ref().zip(row.behind.as_ref()));
        behind.map(|(machine, why)| format!("{machine} was not updated: {why}")).collect()
    }

    pub fn follow_group(&mut self, cx: &mut dyn Releases<Ticket = T>, showing: bool) {
        if showing && self.unseen() > 0 {
            self.startup = Startup::Done;
        }
        if self.listing.is_some() || (!showing && self.startup != Startup::Checking) {
            return;
        }
        let told = (cx.group_told(), cx.apart());
        if self.listed == told {
            return;
        }
        self.listed = told;
        let Some(members) = cx.members() else { return };
        for row in &mut self.rows {
            let Some(name) = &row.machine else { continue };
            let member = members.iter().find(|member| &member.name == name);
            let now = member.map_or(Err("No longer in this group"), |member| reached(member, &self.listed.1));
            // A protocol mismatch can be the first evidence that a skipped machine is reachable.
            let missed = row.check_after == Some(CheckAfter::ProtocolMismatch) && self.listed.1.contains(name);
            if showing || missed || row.can_ask() {
                row.observe(now, cx);
            }
            if missed {
                row.check(cx);
            }
        }
        if showing {
            for member in &members {
                if !self.rows.iter().any(|row| row.machine.as_ref() == Some(&member.name)) {
                    self.rows.push(Row::ask(Some(member), cx));
                }
            }
        }
    }

    fn finish_remote_installs(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        if self.local_last && !self.installing() {
            self.local_last = false;
            self.rows[0].install(cx);
        }
    }

    fn installing(&self) -> bool {
        self.rows.iter().any(|row| matches!(row.pending, Some((_, ReleaseAction::Install { .. }))))
    }

    // A lost connection can withdraw an offer, but a late answer cannot add a restart to the question.
    pub fn select(&mut self, only: Option<usize>) {
        for (i, row) in self.rows.iter_mut().enumerate() {
            row.selected = only.is_none_or(|index| index == i) && row.ready();
        }
    }

    /// What installing the selected updates asks before it goes on: the question, and what going on costs. `only` is
    /// the row asked of, where one is.
    pub fn install_asked(&self, only: Option<usize>) -> Option<(String, String)> {
        let mut names = Vec::new();
        let mut skipped = Vec::new();
        let mut threads = Vec::new();
        let mut restarts = Vec::new();
        let mut impacts = Vec::new();
        let mut reopening = false;
        let (mut turns, mut terminals) = (0, 0);
        for row in &self.rows {
            let name = row.machine.as_deref().unwrap_or("this machine");
            let Some(ReleaseStatus { channel, update: Some(update), .. }) =
                row.status.as_ref().filter(|_| row.selected)
            else {
                skipped.extend(row.left_out().map(|why| format!("{name} ({why})")));
                continue;
            };
            names.push(format!("{name} to {} ({channel:?})", summary(update)));
            if update.restarts() {
                restarts.push(name);
            }
            if !update.affected.is_empty() {
                impacts.push(format!(
                    "Conversations between {name} and {} may need matching protocol updates.",
                    update.affected.join(", ")
                ));
            }
            if row.machine.is_none() && (update.changes.is_empty() || crate::reopen::changed(&update.changes)) {
                reopening = true;
            }
            turns += update.turns;
            terminals += update.terminals;
            threads.extend(update.threads.iter().map(String::as_str));
        }
        if names.is_empty() {
            return None;
        }
        let turn = if turns == 1 { "turn" } else { "turns" };
        let terminal = if terminals == 1 { "terminal" } else { "terminals" };
        let question = format!("Update {}?", names.join(", "));
        let mut costs = if restarts.is_empty() {
            "The daemon, running agents and terminals stay open.".to_owned()
        } else {
            format!(
                "Restarting the daemon on {} ends {turns} active {turn} and all processes in {terminals} {terminal}.",
                restarts.join(", ")
            )
        };
        for impact in impacts {
            costs.push(' ');
            costs.push_str(&impact);
        }
        if only.is_none() && !skipped.is_empty() {
            costs.push_str(&format!(" Skipping {}.", skipped.join(", ")));
        }
        if !threads.is_empty() {
            threads.truncate(4);
            costs.push_str(&format!(" Affected threads include {}.", threads.join(", ")));
        }
        if reopening {
            costs.push_str(" This interface reopens where you are and keeps what you typed.");
        }
        Some((question, costs))
    }

    pub fn question(&self, action: Manage, fit: &dyn Fit) -> Option<Vec<String>> {
        let Manage::Install(only) = action else { return None };
        let (question, costs) = self.install_asked(only)?;
        Some(fit.wrapped(&fit.one_line(&format!("{question} {costs}"))))
    }

    pub fn run(&mut self, action: Manage, cx: &mut dyn Releases<Ticket = T>) {
        if self.installing() && action != Manage::Enter {
            return;
        }
        // Reading versions leaves a scheduled check alone. A manual action takes over.
        if !matches!(action, Manage::Enter | Manage::Refresh) {
            self.startup = Startup::Done;
        }
        match action {
            Manage::Machine(i) => {
                let Some(row) = self.rows.get_mut(i) else { return };
                if row.pending.is_none() {
                    let action = match &row.status {
                        Some(status) => ReleaseAction::Choose(match status.channel {
                            Channel::Stable => Channel::Dev,
                            Channel::Dev => Channel::Stable,
                        }),
                        None if row.availability.is_ok() => {
                            row.check_after = self.group_check.then_some(CheckAfter::Status);
                            ReleaseAction::Status
                        }
                        None => return,
                    };
                    row.send(action, cx);
                }
            }
            Manage::Enter => self.enter(cx),
            Manage::Reopen => cx.reopen(),
            Manage::Check(Some(i)) => {
                if let Some(row) = self.rows.get_mut(i) {
                    row.check(cx);
                }
            }
            Manage::Check(None) => self.check_group(cx),
            Manage::Install(only) => {
                if only.is_none() {
                    for row in self.rows.iter_mut().filter(|row| !row.selected) {
                        row.behind = row.left_out().map(str::to_owned);
                    }
                }
                for row in self.rows.iter_mut().filter(|row| row.selected) {
                    if row.machine.is_none() {
                        self.local_last = true;
                    } else {
                        row.install(cx);
                    }
                }
                self.finish_remote_installs(cx);
            }
            _ if self.busy() => {}
            Manage::Refresh => self.refresh(cx),
            Manage::All(channel) => {
                for target in &mut self.rows {
                    if target.status.is_some() {
                        target.send(ReleaseAction::Choose(channel), cx);
                    }
                }
            }
        }
    }

    /// What came of something asked, with the daemon's answer, where it gave one. Whether it was asked here.
    pub fn heard(&mut self, ticket: T, answer: Option<&Response>, cx: &mut dyn Releases<Ticket = T>) -> bool {
        let failure = || match answer {
            Some(Response::Refused(reason) | Response::Machines(MachinesResponse::Unanswered(reason))) => {
                reason.clone()
            }
            _ => "No reply. Refresh to check.".into(),
        };
        if self.listing == Some(ticket) {
            self.listing = None;
            if let Some(Response::Machines(MachinesResponse::Machines { members, .. })) = answer {
                for member in members {
                    let mut row = Row::ask(Some(member), cx);
                    if self.group_check {
                        row.check(cx);
                    }
                    self.rows.push(row);
                }
            } else {
                self.error = Some(failure());
            }
            return true;
        }
        if let Some(row) = self.rows.iter_mut().find(|row| row.rereading == Some(ticket)) {
            row.reread_as(match answer {
                Some(Response::Machines(MachinesResponse::Release(status))) => Ok(status),
                _ => Err(failure()),
            });
            return true;
        }
        let Some(row) = self.rows.iter_mut().find(|row| row.pending.as_ref().is_some_and(|(t, _)| *t == ticket)) else {
            return false;
        };
        let (_, action) = row.pending.take().unwrap();
        match answer {
            Some(Response::Machines(MachinesResponse::Release(status))) => {
                row.result = match action {
                    ReleaseAction::Install { changes, .. } => {
                        if row.machine.is_none() && reopen(status) {
                            cx.reopen();
                        }
                        let updated =
                            if changes.is_empty() { status.running.clone() } else { package_versions(&changes) };
                        Some(Outcome::Current(format!("Updated to {updated}")))
                    }
                    ReleaseAction::Check if status.update.is_none() => {
                        Some(Outcome::Current("No newer compatible release".into()))
                    }
                    _ => None,
                };
                if row.result.is_some() {
                    row.behind = None;
                }
                row.status = Some(status.clone());
            }
            _ => {
                // A machine that refuses still has what it had, and its reason stays under its row. One that gave no
                // answer may have saved the channel, so its settings are read again.
                if matches!(action, ReleaseAction::Choose(_)) && !matches!(answer, Some(Response::Refused(_))) {
                    row.status = None;
                }
                row.result = Some(match action {
                    ReleaseAction::Install { .. } => {
                        row.behind = Some(failure());
                        Outcome::NotUpdated(failure())
                    }
                    _ => Outcome::Failed(failure()),
                });
            }
        }
        if row.check_after.take() == Some(CheckAfter::Status) {
            row.check(cx);
        }
        self.finish_remote_installs(cx);
        true
    }

    /// The page's rows. `startup` marks the row that switches checking the group on startup, which is
    /// `startup_checks`.
    pub fn lines<A: From<Manage>>(&self, fit: &dyn Fit, confirming_all: bool, startup: (A, bool)) -> Vec<Line<A>> {
        let mut lines = Vec::new();
        let (startup, startup_checks) = startup;
        let choice = |action: Manage, name: &str, said: String| Line::Choice {
            mark: Mark::Act(action.into()),
            name: name.into(),
            said,
            chosen: false,
        };
        let busy = self.busy();
        let installing = self.installing();
        let group = self.rows.len() > 1;
        let scope = if self.rows.iter().any(|row| {
            row.check_after == Some(CheckAfter::Status) || matches!(row.pending, Some((_, ReleaseAction::Check)))
        }) {
            "Checking…"
        } else if group {
            "Each machine’s own channel"
        } else {
            "On this machine"
        };
        if !installing {
            lines.push(choice(Manage::Check(None), "Check for updates", scope.into()));
        }
        let ready = self.rows.iter().filter(|r| r.ready() && (!confirming_all || r.selected)).count();
        if group && !installing && ready > 0 {
            let state = if confirming_all { "selected" } else { "ready" };
            lines.push(choice(
                Manage::Install(None),
                "Update all",
                format!("{ready} of {} machines {state}", self.rows.len()),
            ));
        }
        if installing {
            lines.push(Line::Said("Updating… Keep Lithium open until the updates finish.".into()));
        } else if !busy {
            lines.push(choice(Manage::Refresh, "Refresh", "Read versions and channels".into()));
        }
        if !installing {
            let state = if startup_checks { "On" } else { "Off" };
            lines.push(Line::Choice {
                mark: Mark::Act(startup),
                name: "Check group on startup".into(),
                said: format!("{state} · Each machine asks GitHub"),
                chosen: false,
            });
        }
        if let Some(error) = &self.error {
            lines.push(Line::Said(fit.one_line(error)));
        }
        for (i, row) in self.rows.iter().enumerate() {
            let name = fit.one_line(row.machine.as_deref().unwrap_or("This machine"));
            match &row.status {
                Some(status) => {
                    let (current, next) = match status.channel {
                        Channel::Stable => ("Stable", "Dev"),
                        Channel::Dev => ("Dev", "Stable"),
                    };
                    let version = fit.one_line(&status.running);
                    if status.installed.is_empty() {
                        lines.push(Line::Heading(format!("{name} · {version}")));
                    } else {
                        lines.push(Line::Heading(name));
                        let installed = fit.one_line(&package_versions(&status.installed));
                        lines.extend(fit.wrapped(&installed).into_iter().map(Line::Said));
                        if status.installed.iter().any(|p| p.name == "lithiumd" && p.version != status.running) {
                            lines.push(Line::Said(format!("Daemon {version} still running. Restart pending.")));
                        }
                    }
                    let said = match &row.pending {
                        Some((_, ReleaseAction::Check)) => "Checking…".into(),
                        Some((_, ReleaseAction::Install { .. })) => "Installing…".into(),
                        Some(_) => "Saving…".into(),
                        None if self.local_last && i == 0 => "Waiting for remote machines…".into(),
                        None => format!("Switch to {next}"),
                    };
                    if installing {
                        lines.push(Line::Said(if row.pending.is_some() || (self.local_last && i == 0) {
                            said
                        } else {
                            current.into()
                        }));
                    } else {
                        lines.push(choice(Manage::Machine(i), current, said));
                    }
                    if let Some(result) = &row.result {
                        lines.extend(fit.wrapped(&fit.one_line(result.said())).into_iter().map(Line::Said));
                    }
                    if !installing && row.pending.is_none() {
                        if let Some(update) = &status.update {
                            lines.push(choice(Manage::Install(Some(i)), "Update", fit.one_line(&summary(update))));
                        } else if group {
                            lines.push(choice(Manage::Check(Some(i)), "Check", "Check this machine only".into()));
                        }
                        if row.machine.is_none() && reopen(status) {
                            lines.push(choice(Manage::Reopen, "Reopen Lithium", "Use the installed interface".into()));
                        }
                    }
                }
                None => {
                    lines.push(Line::Heading(name));
                    if let Err(why) = row.availability {
                        lines.push(Line::Said(why.into()));
                    } else if row.check_after == Some(CheckAfter::Status) {
                        lines.push(Line::Said("Checking in background…".into()));
                    } else if row.pending.is_some() {
                        lines.push(Line::Said("Reading settings…".into()));
                    } else {
                        let why = fit.one_line(row.result.as_ref().map_or("Offline", Outcome::said));
                        if installing {
                            lines.push(Line::Said(why));
                        } else {
                            lines.push(choice(Manage::Machine(i), "Retry", why));
                        }
                    }
                }
            }
        }
        if !busy && group {
            lines.push(Line::Heading("Set channel on all reachable machines".into()));
            for (channel, name, description) in [
                (Channel::Stable, "Stable", "Tested releases"),
                (Channel::Dev, "Dev", "Early builds that may have bugs"),
            ] {
                lines.push(choice(Manage::All(channel), name, description.into()));
            }
        }
        lines.push(Line::Said("Changing channels installs nothing and restarts nothing.".into()));
        lines
    }
}
