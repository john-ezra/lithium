//! The updates page every app draws. Each machine follows its own channel and updates just the
//! packages it has installed. An offer that includes the daemon must explain the cost of restarting.
//! The apps ask through [`Releases`] and pass each answer to [`Updates::heard`].
//!
//! The page acts on this machine or on every machine, [`Scope`], and charts what each machine runs. One other
//! machine is managed on a page of its own, which the machines page opens: [`Updates::show_machine`].

mod review;
pub use review::UpdateReview;

use super::pages::Fit;
use super::{ChartRow, Line, Mark};
use crate::daemons::MachinesListed;
use crate::data::{Availability, Channel, Member, PackageVersion, ReleaseAction, ReleaseStatus, UpdateOffer};
use crate::response::Response;
use crate::response::machines::MachinesResponse;
use crate::revision::Revision;
use serde::{Deserialize, Serialize};
use std::time::Duration;

const PACKAGES: [(&str, &str); 3] = [("lithiumd", "Daemon"), ("lithium", "TUI"), ("lithium-gui", "Desktop")];

fn package_name(package: &PackageVersion) -> &str {
    PACKAGES.iter().find(|(name, _)| *name == package.name).map_or(&package.name, |(_, label)| *label)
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
    fn group(&mut self) -> Option<MachinesListed>;
    /// The machines whose daemons speak another protocol than this interface, and so are up, though no daemon of
    /// this one's protocol holds a link to them and the group may say they are offline.
    fn apart(&mut self) -> Vec<String>;
}

/// The group may have no work link or listening address for a member that follows its hub.
pub fn availability(member: &Member) -> Result<Availability, &'static str> {
    if member.off { Err("Switched off here") } else { Ok(member.availability()) }
}

/// What a check, an update or a channel covers: this machine, or every machine of its group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Machine,
    Group,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Scope::Machine => "This machine",
            Scope::Group => "All machines",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manage {
    /// The page opens. No row offers it.
    Enter,
    Refresh,
    /// The page that chooses the release channel of this machine, or of every reachable one.
    Channel(Scope),
    Choose(Option<usize>, Channel),
    Retry(usize),
    Check(Option<usize>),
    Install(Option<usize>),
    Reopen,
}

impl Manage {
    pub fn turns_page(self) -> bool {
        matches!(self, Self::Channel(_))
    }

    pub fn verb(self) -> &'static str {
        match self {
            Self::Enter | Self::Channel(_) => "open",
            Self::Refresh => "retry",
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
    /// Another machine of the group, by the daemon's name for it.
    Machine(String),
    Channel(Scope),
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
    /// The local row comes first. Pop the hub before it so every other installation can be verified.
    waiting: Vec<usize>,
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
        self.availability.is_ok()
    }

    // Only the management reply can establish that a member is unreachable through the hub.
    // A restart itself drops the link and must still be verified.
    fn observe(&mut self, now: Result<Availability, &'static str>, cx: &mut dyn Releases<Ticket = T>) {
        let was = std::mem::replace(&mut self.availability, now);
        if was == now || matches!(self.pending, Some((_, ReleaseAction::Install { .. }))) {
            return;
        }
        if !self.can_ask() {
            self.stop_asking(cx);
            self.status = None;
            self.result.take_if(|result| matches!(result, Outcome::Current(_)));
            self.selected = false;
            self.check_after = None;
        } else {
            self.reread(cx);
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

    /// A check the user asks for reads first the versions that could not be read, once: the answer goes on to
    /// [`Row::check`], which leaves a machine that still cannot be read as it is.
    fn check_asked(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        let unread = self.status.is_none() && self.pending.is_none();
        if unread && matches!(self.availability, Ok(Availability::Online | Availability::Unknown)) {
            self.check_after = Some(CheckAfter::Status);
            self.send(ReleaseAction::Status, cx);
        } else {
            self.check(cx);
        }
    }

    fn ready(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.update.is_some())
    }

    fn name(&self) -> &str {
        self.machine.as_deref().unwrap_or("This machine")
    }

    fn progress(&self, waiting: bool) -> Option<&'static str> {
        match self.pending {
            Some((_, ReleaseAction::Status)) if self.check_after == Some(CheckAfter::Status) => Some("Checking…"),
            Some((_, ReleaseAction::Status)) => Some("Reading versions…"),
            Some((_, ReleaseAction::Check)) => Some("Checking…"),
            Some((_, ReleaseAction::Choose(Channel::Dev))) => Some("Switching to Dev…"),
            Some((_, ReleaseAction::Choose(Channel::Stable))) => Some("Switching to Stable…"),
            Some((_, ReleaseAction::Install { .. })) => Some("Installing…"),
            None if waiting => Some("Waiting for remote machines…"),
            None => None,
        }
    }

    fn unavailable(&self) -> &str {
        self.availability.err().or_else(|| self.result.as_ref().map(Outcome::said)).unwrap_or("Offline")
    }

    fn checking(&self) -> bool {
        self.check_after == Some(CheckAfter::Status) || matches!(self.pending, Some((_, ReleaseAction::Check)))
    }

    /// Why what was asked of the machine failed, in its own words, which the chart has no room for.
    fn fault(&self) -> Option<&str> {
        match self.result.as_ref().filter(|_| self.progress(false).is_none() && self.availability.is_ok())? {
            Outcome::Failed(why) | Outcome::NotUpdated(why) => Some(why),
            Outcome::Current(_) => None,
        }
    }

    /// The machine's row of the chart: its name, then the version of each of [`PACKAGES`], or why it has none to
    /// show. A machine that is doing something, or that something is to be done about, says so after them.
    fn charted(&self, waiting: bool, fit: &dyn Fit) -> ChartRow {
        let name = fit.cut_name(&fit.one_line(self.name()));
        let progress = self.progress(waiting);
        let Some(status) = &self.status else {
            let said = match (progress, self.availability, &self.result) {
                (Some(doing), ..) => doing,
                (None, Err(why), _) => why,
                (None, Ok(_), Some(_)) => "Request failed",
                (None, Ok(_), None) => "Offline",
            };
            return ChartRow { cells: vec![name], said: said.into() };
        };
        let restarts = status.installed.iter().any(|p| p.name == "lithiumd" && p.version != status.running);
        let said = match (&self.result, progress) {
            (_, Some(doing)) => doing,
            (Some(Outcome::Failed(_)), _) => "Request failed",
            (Some(Outcome::NotUpdated(_)), _) => "Update failed",
            _ if self.ready() => "Update available",
            _ if restarts => "Restart pending",
            _ => "",
        };
        // The daemon is charted as it runs, which is what answers, and each interface as it is installed.
        let version = |(package, _): &(&str, &str)| {
            let installed = status.installed.iter().find(|p| p.name == *package).map(|p| p.version.as_str());
            let shown = if *package == "lithiumd" { Some(status.running.as_str()) } else { installed };
            shown.map_or("-".to_owned(), |version| fit.one_line(version))
        };
        ChartRow { cells: [name].into_iter().chain(PACKAGES.iter().map(version)).collect(), said: said.into() }
    }

    fn current(&self) -> bool {
        matches!(self.result, Some(Outcome::Current(_)))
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
            (Some(Outcome::Failed(_)), _) => Some("update check failed"),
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
            waiting: Vec::new(),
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

    /// A check of this machine alone asks nothing of the others, whose rows come once the page shows.
    pub fn check_on_startup(&mut self, scope: Scope, cx: &mut dyn Releases<Ticket = T>) {
        if self.startup != Startup::Waiting {
            return;
        }
        self.startup = Startup::Checking;
        match scope {
            Scope::Group => {
                if self.rows.is_empty() {
                    self.refresh(cx);
                }
                self.check_group(cx);
            }
            Scope::Machine => {
                if self.rows.is_empty() {
                    self.rows = vec![Row::ask(None, cx)];
                }
                self.rows[0].check(cx);
            }
        }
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
            Page::Machine(machine) => Some(machine.clone()),
            Page::Channel(Scope::Machine) => Some("This machine’s channel".into()),
            Page::Channel(Scope::Group) => Some("Group channel".into()),
        }
    }

    /// The page of one other machine, which the machines page opens. Shown once the updates page has opened.
    pub fn show_machine(&mut self, machine: String) {
        self.page = Page::Machine(machine);
    }

    /// The row the user came from, where the first page has it.
    pub fn back(&mut self) -> Option<Manage> {
        match std::mem::take(&mut self.page) {
            Page::Overview => None,
            Page::Machine(_) => Some(Manage::Check(Some(0))),
            Page::Channel(scope) => Some(Manage::Channel(scope)),
        }
    }

    // The rows outlive the page.
    fn enter(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        if self.rows.is_empty() || (self.error.is_some() && !self.busy()) {
            return self.refresh(cx);
        }
        if !self.installing()
            && let Some(MachinesListed { members, .. }) = cx.group()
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
            row.check_asked(cx);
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
        let Some(MachinesListed { members, .. }) = cx.group() else { return };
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
        while !self.installing()
            && let Some(index) = self.waiting.pop()
        {
            let row = &mut self.rows[index];
            if row.selected {
                row.install(cx);
            }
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

    pub fn run(&mut self, action: Manage, cx: &mut dyn Releases<Ticket = T>) {
        if self.installing() && action != Manage::Enter && !action.turns_page() {
            return;
        }
        // Reading versions leaves a scheduled check alone. A manual action takes over.
        if !matches!(action, Manage::Enter | Manage::Refresh) && !action.turns_page() {
            self.startup = Startup::Done;
        }
        match action {
            Manage::Channel(scope) => self.page = Page::Channel(scope),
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
                    row.check_asked(cx);
                }
            }
            Manage::Check(None) => self.check_group(cx),
            Manage::Install(only) => {
                if only.is_none() {
                    for row in self.rows.iter_mut().filter(|row| !row.selected) {
                        row.behind = row.left_out().map(str::to_owned);
                    }
                }
                let hub = cx.group().filter(|group| !group.is_hub).map(|group| group.hub);
                for (index, row) in self.rows.iter_mut().enumerate().filter(|(_, row)| row.selected) {
                    let restarts =
                        row.status.as_ref().and_then(|s| s.update.as_ref()).is_some_and(UpdateOffer::restarts);
                    if row.machine.is_none() || (row.machine == hub && restarts) {
                        self.waiting.push(index);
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
            _ => "No reply. Check for updates to ask again.".into(),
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

    /// The check as an interface opens is the interface's own to keep: `startup` is what it is set to, none where it
    /// is off, with what choosing each of its values does.
    pub fn lines<A: From<Manage>>(
        &self,
        fit: &dyn Fit,
        startup: (Option<Scope>, impl Fn(Option<Scope>) -> A),
    ) -> Vec<Line<A>> {
        match &self.page {
            Page::Overview => self.overview(fit, startup),
            Page::Machine(machine) => match self.rows.iter().position(|row| row.machine.as_ref() == Some(machine)) {
                Some(i) => self.machine(i, fit),
                None if self.listing.is_some() => vec![Line::Said("Reading versions…".into())],
                None if self.error.is_some() => self.unlisted(fit),
                None => vec![Line::Said("No longer in this group".into())],
            },
            Page::Channel(scope) => self.channel(*scope, fit),
        }
    }

    fn overview<A: From<Manage>>(
        &self,
        fit: &dyn Fit,
        (startup, set_startup): (Option<Scope>, impl Fn(Option<Scope>) -> A),
    ) -> Vec<Line<A>> {
        let mut lines = Vec::new();
        let group = self.rows.len() > 1;
        let here = self.rows.first();
        let installing = self.installing();
        if installing {
            lines.push(Line::Said("Updating… Keep Lithium open until the updates finish.".into()));
        } else {
            lines.push(Line::Heading("Check for updates".into()));
            let scopes = if group { &[Scope::Machine, Scope::Group][..] } else { &[Scope::Machine] };
            let button = |scope: &Scope| {
                let only = (*scope == Scope::Machine).then_some(0);
                (Mark::Act(Manage::Check(only).into()), scope.name().to_owned())
            };
            let count = |counted: fn(&Row<T>) -> bool| self.rows.iter().filter(|row| counted(row)).count();
            let (all, ready, current) = (self.rows.len(), count(Row::ready), count(Row::current));
            // What the last check found, of however many machines it was.
            let found = match () {
                () if count(Row::checking) > 0 => "Checking…".to_owned(),
                () if ready > 0 && !group => "Update available".to_owned(),
                () if ready > 0 => format!("{ready} of {all} machines have updates"),
                () if current == 0 => String::new(),
                () if current == all => "Up to date".to_owned(),
                () => format!("{current} of {all} machines up to date"),
            };
            lines.push(Line::Buttons { buttons: scopes.iter().map(button).collect(), said: found });

            let offer = here.and_then(|row| row.status.as_ref()).and_then(|status| status.update.as_ref());
            let reopens = here.and_then(|row| row.status.as_ref()).is_some_and(reopen);
            if ready > 0 || reopens {
                lines.push(Line::Heading("Install updates".into()));
            }
            if let Some(offer) = offer {
                lines.push(choice(Manage::Install(Some(0)), Scope::Machine.name(), fit.one_line(&summary(offer))));
            }
            if group && ready > 0 {
                let said = format!("{ready} of {all} machines ready");
                lines.push(choice(Manage::Install(None), Scope::Group.name(), said));
            }
            if reopens {
                lines.push(choice(Manage::Reopen, "Reopen Lithium", "Use the installed interface"));
            }
        }

        lines.push(Line::Heading("Versions".into()));
        let columns = ["Machine"].into_iter().chain(PACKAGES.iter().map(|(_, label)| *label));
        lines.push(Line::Chart {
            columns: columns.map(str::to_owned).collect(),
            rows: self.rows.iter().enumerate().map(|(i, row)| row.charted(self.waiting.contains(&i), fit)).collect(),
        });
        for row in &self.rows {
            if let Some(why) = row.fault() {
                let said = format!("{}: {why}", fit.one_line(row.name()));
                lines.extend(fit.wrapped(&said).into_iter().map(Line::Said));
            }
        }
        lines.extend(self.unlisted(fit));
        if installing {
            return lines;
        }

        lines.push(Line::Heading("Release channel".into()));
        let channel = |row: &Row<T>| row.status.as_ref().map(|status| status.channel);
        let named = |channel: Option<Channel>| channel.map_or(String::new(), |channel| format!("{channel:?}"));
        lines.push(choice(Manage::Channel(Scope::Machine), Scope::Machine.name(), named(here.and_then(channel))));
        if group {
            let mut known = self.rows.iter().filter_map(channel);
            let first = known.next();
            let said = if known.all(|channel| Some(channel) == first) { named(first) } else { "Stable and Dev".into() };
            lines.push(choice(Manage::Channel(Scope::Group), Scope::Group.name(), said));
        }

        lines.push(Line::Heading("Check for updates on startup".into()));
        let asks = [
            (None, "Off", ""),
            (Some(Scope::Machine), Scope::Machine.name(), "This machine asks GitHub"),
            (Some(Scope::Group), Scope::Group.name(), "Each machine asks GitHub"),
        ];
        lines.extend(asks.into_iter().map(|(scope, name, said)| Line::Choice {
            mark: Mark::Act(set_startup(scope)),
            name: name.into(),
            said: said.into(),
            chosen: scope == startup,
        }));
        lines
    }

    /// Why the machines of the group could not be listed, with the way to ask again, where they could not.
    fn unlisted<A: From<Manage>>(&self, fit: &dyn Fit) -> Vec<Line<A>> {
        let Some(error) = &self.error else { return Vec::new() };
        let mut lines: Vec<Line<A>> = fit.wrapped(error).into_iter().map(Line::Said).collect();
        if !self.busy() {
            lines.push(choice(Manage::Refresh, "Try again", "Read versions and channels"));
        }
        lines
    }

    fn machine<A: From<Manage>>(&self, i: usize, fit: &dyn Fit) -> Vec<Line<A>> {
        let row = &self.rows[i];
        let mut lines = Vec::new();
        let progress = row.progress(self.waiting.contains(&i));
        let Some(status) = &row.status else {
            let why = progress.unwrap_or_else(|| row.unavailable());
            lines.extend(fit.wrapped(why).into_iter().map(Line::Said));
            if progress.is_none() && row.availability.is_ok() && !self.installing() {
                lines.push(choice(Manage::Retry(i), "Retry", "Read versions again"));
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
        channels(&mut lines, Some(i), Some(status.channel));
        lines
    }

    /// Where each machine of the scope stands, then the channels to choose among for all of them.
    fn channel<A: From<Manage>>(&self, scope: Scope, fit: &dyn Fit) -> Vec<Line<A>> {
        let only = (scope == Scope::Machine).then_some(0);
        let rows = || self.rows.iter().enumerate().filter(|(i, _)| only.is_none_or(|only| only == *i));
        let mut lines = Vec::new();
        if scope == Scope::Group {
            lines.push(Line::Heading("All reachable machines".into()));
        }
        for (i, row) in rows() {
            let state = match (row.progress(self.waiting.contains(&i)), &row.status) {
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
        let busy = match scope {
            Scope::Machine => rows().any(|(_, row)| row.pending.is_some()),
            Scope::Group => self.busy(),
        };
        if !busy {
            let mut known = rows().filter_map(|(_, row)| row.status.as_ref().map(|status| status.channel));
            if let Some(first) = known.next() {
                let same = known.all(|channel| channel == first);
                channels(&mut lines, only, same.then_some(first));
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
