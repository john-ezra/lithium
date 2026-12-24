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

fn package_name(package: &PackageVersion) -> &str {
    match package.name.as_str() {
        "lithiumd" => "Daemon",
        "lithium" => "TUI",
        "lithium-gui" => "Desktop",
        name => name,
    }
}

fn package_version(package: &PackageVersion) -> String {
    format!("{} {}", package_name(package), package.version)
}

/// All the packages in a selection, including any required companions.
pub fn package_versions(packages: &[PackageVersion]) -> String {
    packages.iter().map(package_version).collect::<Vec<_>>().join(", ")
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
    GroupChannel,
    Choose(Option<usize>, Channel),
    Retry(usize),
    Check(Option<usize>),
    Install(Option<usize>),
    Reopen,
}

impl Manage {
    pub fn turns_page(self) -> bool {
        matches!(self, Self::Machine(_) | Self::GroupChannel)
    }

    pub fn verb(self) -> &'static str {
        match self {
            Self::Enter | Self::Machine(_) | Self::GroupChannel => "open",
            Self::Refresh => "refresh",
            Self::Choose(..) => "choose",
            Self::Retry(_) => "retry",
            Self::Check(_) => "check",
            Self::Install(_) => "review",
            Self::Reopen => "reopen",
        }
    }
}

#[derive(Default)]
enum Page {
    #[default]
    Overview,
    Machine(Option<String>),
    GroupChannel,
}

pub struct Updates<T> {
    page: Page,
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
            self.result.take_if(|result| matches!(result, Outcome::Current(_)));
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

    fn name(&self) -> &str {
        self.machine.as_deref().unwrap_or("This machine")
    }

    fn progress(&self, local_last: bool) -> Option<&'static str> {
        match self.pending {
            Some((_, ReleaseAction::Status)) if self.check_after == Some(CheckAfter::Status) => Some("Checking…"),
            Some((_, ReleaseAction::Status)) => Some("Reading versions…"),
            Some((_, ReleaseAction::Check)) => Some("Checking…"),
            Some((_, ReleaseAction::Choose(Channel::Dev))) => Some("Switching to Dev…"),
            Some((_, ReleaseAction::Choose(Channel::Stable))) => Some("Switching to Stable…"),
            Some((_, ReleaseAction::Install { .. })) => Some("Installing…"),
            None if local_last && self.machine.is_none() => Some("Waiting for remote machines…"),
            None => None,
        }
    }

    fn unavailable(&self) -> &str {
        self.availability.err().or_else(|| self.result.as_ref().map(Outcome::said)).unwrap_or("Offline")
    }

    fn summary(&self, local_last: bool) -> String {
        let progress = self.progress(local_last);
        let Some(status) = &self.status else {
            return progress.unwrap_or_else(|| self.unavailable()).into();
        };
        let state = match (&self.result, progress) {
            (_, Some(doing)) => doing,
            (Some(Outcome::Failed(_)), _) => "Request failed",
            (Some(Outcome::NotUpdated(_)), _) => "Update failed",
            _ if self.ready() => "Update available",
            (Some(Outcome::Current(_)), _) => "Up to date",
            _ => "Not checked",
        };
        format!("{:?} · {state} · Daemon {}", status.channel, status.running)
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
            page: Page::Overview,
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
        self.page = Page::Overview;
        let reviewing = self.unseen() > 0;
        if self.startup == Startup::Checking {
            // Include machines paired since startup when the user first opens Updates.
            self.listed = Default::default();
        }
        reviewing.then_some(Manage::Install((self.rows.len() == 1).then_some(0)))
    }

    pub fn detail_title(&self) -> Option<String> {
        match &self.page {
            Page::Overview => None,
            Page::Machine(machine) => Some(machine.as_deref().unwrap_or("This machine").to_owned()),
            Page::GroupChannel => Some("Group channel".into()),
        }
    }

    /// The row the user came from, even if the group changed with its details open.
    pub fn back(&mut self) -> Option<Manage> {
        match std::mem::take(&mut self.page) {
            Page::Overview => None,
            Page::Machine(machine) => Some(
                self.rows.iter().position(|row| row.machine == machine).map_or(Manage::Check(None), Manage::Machine),
            ),
            Page::GroupChannel => Some(Manage::GroupChannel),
        }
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
        if self.installing() && action != Manage::Enter && !action.turns_page() {
            return;
        }
        // Reading versions leaves a scheduled check alone. A manual action takes over.
        if !matches!(action, Manage::Enter | Manage::Refresh) && !action.turns_page() {
            self.startup = Startup::Done;
        }
        match action {
            Manage::Machine(i) => {
                if let Some(row) = self.rows.get(i) {
                    self.page = Page::Machine(row.machine.clone());
                }
            }
            Manage::GroupChannel => self.page = Page::GroupChannel,
            Manage::Retry(i) => {
                if let Some(row) = self.rows.get_mut(i)
                    && row.status.is_none()
                    && row.availability.is_ok()
                    && row.pending.is_none()
                {
                    row.check_after = self.group_check.then_some(CheckAfter::Status);
                    row.send(ReleaseAction::Status, cx);
                }
            }
            Manage::Choose(only, channel) => {
                if only.is_none() && self.busy() {
                    return;
                }
                for (i, row) in self.rows.iter_mut().enumerate() {
                    if only.is_none_or(|index| index == i)
                        && row.pending.is_none()
                        // A different interface may have changed a member since the group was read.
                        && row.status.as_ref().is_some_and(|status| only.is_none() || status.channel != channel)
                    {
                        row.send(ReleaseAction::Choose(channel), cx);
                    }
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

    /// The startup switch belongs to the interface, even when checking the whole group.
    pub fn lines<A: From<Manage>>(&self, fit: &dyn Fit, confirming_all: bool, startup: (A, bool)) -> Vec<Line<A>> {
        match &self.page {
            Page::Overview => self.overview(fit, confirming_all, startup),
            Page::Machine(machine) => {
                let Some(i) = self.rows.iter().position(|row| &row.machine == machine) else {
                    return vec![Line::Said("No longer in this group".into())];
                };
                self.machine(i, fit)
            }
            Page::GroupChannel => self.group_channel(fit),
        }
    }

    fn overview<A: From<Manage>>(&self, fit: &dyn Fit, confirming_all: bool, startup: (A, bool)) -> Vec<Line<A>> {
        let mut lines = Vec::new();
        let group = self.rows.len() > 1;
        if group {
            lines.push(Line::Heading("Group actions".into()));
        }
        let installing = self.installing();
        if installing {
            lines.push(Line::Said("Updating… Keep Lithium open until the updates finish.".into()));
        } else {
            let checking = self.rows.iter().any(|row| {
                row.check_after == Some(CheckAfter::Status) || matches!(row.pending, Some((_, ReleaseAction::Check)))
            });
            let scope = match (checking, group) {
                (true, _) => "Checking…",
                (false, true) => "Each machine’s own channel",
                (false, false) => "On this machine",
            };
            lines.push(choice(Manage::Check(None), "Check for updates", scope));
            let ready = self.rows.iter().filter(|r| r.ready() && (!confirming_all || r.selected)).count();
            if ready > 0 {
                if group {
                    let state = if confirming_all { "selected" } else { "ready" };
                    lines.push(choice(
                        Manage::Install(None),
                        "Update all",
                        format!("{ready} of {} machines {state}", self.rows.len()),
                    ));
                } else {
                    lines.push(choice(Manage::Install(Some(0)), "Update", "This machine"));
                }
            }
            if !self.busy() {
                lines.push(choice(Manage::Refresh, "Refresh", "Read versions and channels"));
            }
            if group {
                lines.push(choice(Manage::GroupChannel, "Set group channel", "All reachable machines"));
            }
        }
        if let Some(error) = &self.error {
            lines.extend(fit.wrapped(error).into_iter().map(Line::Said));
        }
        lines.push(Line::Heading("Machines".into()));
        for (i, row) in self.rows.iter().enumerate() {
            let name = fit.cut_name(&fit.one_line(row.name()));
            lines.push(choice(Manage::Machine(i), &name, fit.one_line(&row.summary(self.local_last))));
        }
        if !installing {
            let (startup, startup_checks) = startup;
            let state = if startup_checks { "On" } else { "Off" };
            lines.push(Line::Heading("On this machine".into()));
            lines.push(Line::Choice {
                mark: Mark::Act(startup),
                name: "Check group on startup".into(),
                said: format!("{state} · Each machine asks GitHub"),
                chosen: false,
            });
        }
        lines
    }

    fn machine<A: From<Manage>>(&self, i: usize, fit: &dyn Fit) -> Vec<Line<A>> {
        let row = &self.rows[i];
        let mut lines = Vec::new();
        let progress = row.progress(self.local_last);
        let Some(status) = &row.status else {
            let why = progress.unwrap_or_else(|| row.unavailable());
            lines.extend(fit.wrapped(why).into_iter().map(Line::Said));
            if progress.is_none() && row.availability.is_ok() && !self.installing() {
                lines.push(choice(Manage::Retry(i), "Retry", "Connect directly"));
            }
            return lines;
        };

        lines.push(Line::Heading("Installed".into()));
        if status.installed.is_empty() {
            lines.push(Line::Status { name: "Daemon".into(), said: fit.one_line(&status.running) });
        } else {
            for package in &status.installed {
                lines.push(Line::Status {
                    name: fit.one_line(package_name(package)),
                    said: fit.one_line(&package.version),
                });
            }
            if status.installed.iter().any(|p| p.name == "lithiumd" && p.version != status.running) {
                let running = fit.one_line(&status.running);
                lines.push(Line::Said(format!("Daemon {running} still running. Restart pending.")));
            }
        }
        lines.push(Line::Heading("Actions".into()));
        if let Some(result) = &row.result {
            lines.extend(fit.wrapped(result.said()).into_iter().map(Line::Said));
        }
        if let Some(progress) = progress {
            lines.push(Line::Said(progress.into()));
        }
        if self.installing() || progress.is_some() {
            lines.push(Line::Said(format!("Release channel · {:?}", status.channel)));
            return lines;
        }
        if let Some(update) = &status.update {
            lines.push(choice(Manage::Install(Some(i)), "Update", fit.one_line(&summary(update))));
        } else {
            lines.push(choice(
                Manage::Check(Some(i)),
                "Check for updates",
                format!("{} only", fit.one_line(row.name())),
            ));
        }
        if row.machine.is_none() && reopen(status) {
            lines.push(choice(Manage::Reopen, "Reopen Lithium", "Use the installed interface"));
        }
        channels(&mut lines, Some(i), Some(status.channel));
        lines
    }

    fn group_channel<A: From<Manage>>(&self, fit: &dyn Fit) -> Vec<Line<A>> {
        let mut lines = vec![Line::Heading("All reachable machines".into())];
        for row in &self.rows {
            let state = match (row.progress(self.local_last), &row.status) {
                (Some(progress), _) => progress.into(),
                (_, Some(status)) => format!("{:?}", status.channel),
                (_, None) => row.unavailable().to_owned(),
            };
            lines.push(Line::Status { name: fit.one_line(row.name()), said: fit.one_line(&state) });
            if row.status.is_some()
                && let Some(Outcome::Failed(why)) = &row.result
            {
                lines.extend(fit.wrapped(why).into_iter().map(Line::Said));
            }
        }
        if !self.busy() {
            let mut known = self.rows.iter().filter_map(|row| row.status.as_ref().map(|status| status.channel));
            if let Some(first) = known.next() {
                let same = known.all(|channel| channel == first);
                channels(&mut lines, None, same.then_some(first));
            }
        }
        lines
    }
}

fn choice<A: From<Manage>>(action: Manage, name: &str, said: impl Into<String>) -> Line<A> {
    Line::Choice { mark: Mark::Act(action.into()), name: name.into(), said: said.into(), chosen: false }
}

fn channels<A: From<Manage>>(lines: &mut Vec<Line<A>>, only: Option<usize>, current: Option<Channel>) {
    lines.push(Line::Heading("Release channel".into()));
    for (channel, said) in [(Channel::Stable, "Tested releases"), (Channel::Dev, "Early builds that may have bugs")] {
        lines.push(Line::Choice {
            mark: Mark::Act(Manage::Choose(only, channel).into()),
            name: format!("{channel:?}"),
            said: said.into(),
            chosen: current == Some(channel),
        });
    }
    lines.push(Line::Said("Changing channels installs nothing and restarts nothing.".into()));
}
