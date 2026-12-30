//! The updates page every app draws. Each machine follows its own channel and updates just the
//! packages it has installed. An offer that includes the daemon must explain the cost of restarting.
//! The apps ask through [`Releases`] and pass each answer to [`Updates::heard`].

mod review;
pub use review::UpdateReview;

use super::pages::Fit;
use super::{Line, Mark, Stop};
use crate::daemons::MachinesListed;
use crate::data::{Availability, Channel, Member, PackageVersion, ReleaseAction, ReleaseStatus, UpdateOffer};
use crate::keys::Command;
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

/// Which machines this interface checks on startup.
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
    Choose(Option<usize>, Channel),
    Retry(usize),
    Check(Option<usize>),
    Install(Option<usize>),
    Reopen,
}

impl Manage {
    pub fn verb(self) -> &'static str {
        match self {
            Self::Enter => "open",
            Self::Refresh => "retry",
            Self::Choose(..) => "choose",
            Self::Retry(_) => "retry",
            Self::Check(_) => "check",
            Self::Install(_) => "review",
            Self::Reopen => "reopen",
        }
    }
}

pub struct Updates<T> {
    listing: Option<T>,
    /// What to ask of members still being listed.
    group_check: Option<Check>,
    /// The telling of the group the rows follow, and the machines then [`apart`].
    listed: (Revision, Vec<String>),
    rows: Vec<Row<T>>,
    error: Option<String>,
    /// The local row comes first. Pop the hub before it so every other installation can be verified.
    waiting: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Check {
    Notify,
    Quiet,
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

struct Row<T> {
    machine: Option<String>,
    pending: Option<(T, ReleaseAction)>,
    /// Asks whether what the row shows is still so. The row goes on showing it until the answer.
    rereading: Option<T>,
    asked: Option<Check>,
    check_after: Option<CheckAfter>,
    selected: bool,
    /// Why an update left it as it was, until it is updated or found to have nothing newer.
    behind: Option<String>,
    result: Option<Outcome>,
    availability: Result<Availability, &'static str>,
    status: Option<ReleaseStatus>,
}

impl<T: Copy + Eq> Row<T> {
    fn new(member: Option<&Member>, apart: &[String]) -> Self {
        Self {
            machine: member.map(|m| m.name.clone()),
            pending: None,
            rereading: None,
            asked: None,
            check_after: None,
            selected: false,
            behind: None,
            result: None,
            availability: member.map_or(Ok(Availability::Online), |member| reached(member, apart)),
            status: None,
        }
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
            self.pending = None;
            self.rereading = None;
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

    fn check_asked(&mut self, check: Check, cx: &mut dyn Releases<Ticket = T>) {
        // An early manual check covers just this machine. Leave its result or pending request alone.
        if check == Check::Notify && self.asked.is_some() {
            return;
        }
        self.asked = Some(check);
        let unread = self.status.is_none() && self.pending.is_none();
        if unread && matches!(self.availability, Ok(Availability::Online | Availability::Unknown)) {
            self.check_after = Some(CheckAfter::Status);
            self.send(ReleaseAction::Status, cx);
        } else {
            self.check(cx);
        }
    }

    /// The channel the machine is on, which is the one it was last asked to take while it has not answered, so
    /// that a value chosen shows as chosen at once.
    fn channel(&self) -> Option<Channel> {
        match self.pending {
            Some((_, ReleaseAction::Choose(channel))) => Some(channel),
            _ => self.status.as_ref().map(|status| status.channel),
        }
    }

    fn ready(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.update.is_some())
    }

    fn unseen(&self) -> bool {
        self.asked == Some(Check::Notify) && self.ready()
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

    fn checking(&self) -> bool {
        self.check_after == Some(CheckAfter::Status) || matches!(self.pending, Some((_, ReleaseAction::Check)))
    }

    fn action<A: From<Manage>>(&self, i: usize, group: bool) -> Option<(Stop<A>, &'static str)> {
        if !self.can_ask() || self.pending.is_some() && !self.checking() {
            return None;
        }
        let check = Manage::Check(Some(i));
        let update = Manage::Install(Some(i));
        let retry = Manage::Retry(i);
        let (at, label) = if self.ready() {
            (update, "Update")
        } else if self.status.is_none() && !self.checking() {
            (retry, "Retry")
        } else if group {
            (check, "Check")
        } else {
            return None;
        };
        // A check changes the button, but the next Enter still belongs to this machine.
        let mark = |act: Manage| Mark::Act(act.into());
        let others = [check, update, retry].into_iter().filter(|act| *act != at).map(mark).collect();
        Some((Stop { at: mark(at), others, select: false }, label))
    }

    fn message(&self, waiting: bool, installing: bool) -> String {
        if let Some(doing) = self.progress(waiting) {
            doing.to_owned()
        } else if let Err(why) = self.availability {
            why.to_owned()
        } else if let Some(Outcome::Failed(why) | Outcome::NotUpdated(why)) = &self.result {
            why.clone()
        } else if installing && self.ready() {
            "Update available".to_owned()
        } else if let Some(status) = &self.status
            && status.installed.iter().any(|p| p.name == "lithiumd" && p.version != status.running)
        {
            format!("Daemon {} still running. Restart pending.", status.running)
        } else if let Some(Outcome::Current(said)) = &self.result {
            said.clone()
        } else if self.status.is_none() {
            "Offline".to_owned()
        } else {
            String::new()
        }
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
        // Group requests always answer. Ignore a superseded reply here, leaving the app to receive it.
        self.rereading = None;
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
            group_check: None,
            listed: Default::default(),
            rows: Vec::new(),
            error: None,
            waiting: Vec::new(),
        }
    }
}

/// How long after an interface opens it checks for updates.
pub const STARTUP_CHECK_AFTER: Duration = Duration::from_secs(15);

pub const UPDATE_ACTIONS: [(&str, Command); 2] = [("Review", Command::Updates), ("Dismiss", Command::DismissUpdate)];

pub fn update_notice(machines: usize) -> String {
    match machines {
        1 => "Update available for 1 machine".to_owned(),
        n => format!("Updates available for {n} machines"),
    }
}

impl<T: Copy + Eq> Updates<T> {
    fn busy(&self) -> bool {
        self.listing.is_some() || self.rows.iter().any(|row| row.pending.is_some())
    }

    pub fn check_on_startup(&mut self, scope: Scope, cx: &mut dyn Releases<Ticket = T>) {
        if self.group_check.is_some() {
            return;
        }
        match scope {
            Scope::Group => self.enter(Some(Check::Notify), cx),
            Scope::Machine => {
                self.ensure_local();
                self.rows[0].check_asked(Check::Notify, cx);
            }
        }
    }

    pub fn unseen(&self) -> usize {
        self.rows.iter().filter(|row| row.unseen()).count()
    }

    /// Late replies still belong in Settings, but the notice stays hidden for the rest of this launch.
    pub fn dismiss_notice(&mut self) {
        self.group_check = self.group_check.map(|_| Check::Quiet);
        for row in &mut self.rows {
            row.asked = row.asked.map(|_| Check::Quiet);
        }
    }

    /// The install to mark when opening the page to review an update found at startup.
    pub fn review(&mut self) -> Option<Manage> {
        let i = self.rows.iter().position(Row::unseen)?;
        self.dismiss_notice();
        Some(Manage::Install((self.rows.len() == 1).then_some(i)))
    }

    // The local row always comes first, even when the first version requested is a remote one.
    fn ensure_local(&mut self) {
        if self.rows.is_empty() {
            self.rows.push(Row::new(None, &[]));
        }
    }

    // The rows outlive the page. Keep an offer until the machine reports a change.
    fn enter(&mut self, check: Option<Check>, cx: &mut dyn Releases<Ticket = T>) {
        if self.rows.is_empty() || self.error.is_some() && !self.busy() {
            self.refresh(cx);
        } else {
            self.sync_group(cx, true, true);
        }
        for row in &mut self.rows {
            if check.is_none() || row.status.is_none() {
                row.reread(cx);
            }
        }
        if let Some(check) = check {
            self.check_group(check, cx);
        }
    }

    pub fn look(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        self.enter((!self.installing()).then_some(Check::Quiet), cx);
    }

    fn check_group(&mut self, check: Check, cx: &mut dyn Releases<Ticket = T>) {
        self.group_check = Some(check);
        for row in &mut self.rows {
            row.check_asked(check, cx);
        }
    }

    fn refresh(&mut self, cx: &mut dyn Releases<Ticket = T>) {
        self.group_check = None;
        self.listed = (cx.group_told(), cx.apart());
        self.error = None;
        self.rows = vec![Row::new(None, &[])];
        self.rows[0].reread(cx);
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
            self.dismiss_notice();
        }
        if showing || self.group_check == Some(Check::Notify) {
            self.sync_group(cx, showing, false);
        }
    }

    fn sync_group(&mut self, cx: &mut dyn Releases<Ticket = T>, showing: bool, entering: bool) {
        if self.listing.is_some() {
            return;
        }
        let told = (cx.group_told(), cx.apart());
        if !entering && self.listed == told {
            return;
        }
        self.listed = told;
        let Some(MachinesListed { members, .. }) = cx.group() else { return };
        if entering && !self.installing() {
            self.rows.retain(|row| {
                row.machine.as_ref().is_none_or(|name| members.iter().any(|member| &member.name == name))
            });
        }
        for row in &mut self.rows {
            let Some(name) = &row.machine else { continue };
            let member = members.iter().find(|member| &member.name == name);
            let now = member.map_or(Err("No longer in this group"), |member| reached(member, &self.listed.1));
            // A protocol mismatch can be the first evidence that a skipped machine is reachable.
            let missed = row.check_after == Some(CheckAfter::ProtocolMismatch) && self.listed.1.contains(name);
            if showing || missed || now.is_err() {
                row.observe(now, cx);
            }
            if missed {
                row.check(cx);
            }
        }
        for member in &members {
            if showing && !self.rows.iter().any(|row| row.machine.as_ref() == Some(&member.name)) {
                let mut row = Row::new(Some(member), &self.listed.1);
                row.reread(cx);
                self.rows.push(row);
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
        if self.installing() && action != Manage::Enter {
            return;
        }
        match action {
            Manage::Retry(i) => {
                if let Some(row) = self.rows.get_mut(i)
                    && row.status.is_none()
                    && row.availability.is_ok()
                    && row.pending.is_none()
                {
                    row.check_after = self.group_check.map(|_| CheckAfter::Status);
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
            Manage::Enter => self.enter(None, cx),
            Manage::Reopen => cx.reopen(),
            Manage::Check(Some(i)) => {
                if let Some(row) = self.rows.get_mut(i) {
                    row.check_asked(Check::Quiet, cx);
                }
            }
            Manage::Check(None) => self.check_group(Check::Quiet, cx),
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
                    let mut row = Row::new(Some(member), &cx.apart());
                    row.reread(cx);
                    if let Some(check) = self.group_check {
                        row.check_asked(check, cx);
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
                    ReleaseAction::Check if status.update.is_none() => Some(Outcome::Current("Up to date".into())),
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

    pub fn lines<A: From<Manage>>(&self, fit: &dyn Fit, startup: (Scope, impl Fn(Scope) -> A)) -> Vec<Line<A>> {
        let group = self.rows.len() > 1;
        let mut lines = Vec::new();
        let installing = self.installing();
        if installing {
            lines.push(Line::Said("Updating… Keep Lithium open until the updates finish.".into()));
        } else {
            let count = |counted: fn(&Row<T>) -> bool| self.rows.iter().filter(|row| counted(row)).count();
            let (all, ready, current) = (self.rows.len(), count(Row::ready), count(Row::current));
            let found = match () {
                () if ready > 0 => String::new(),
                () if count(Row::checking) > 0 => "Checking…".to_owned(),
                () if current == 0 => String::new(),
                () if current == all => "Up to date".to_owned(),
                () => format!("{current} of {all} machines up to date"),
            };
            lines.push(choice(Manage::Check(None), "Check for updates", found));
            if group && ready > 0 {
                let said = format!("{ready} of {all} machines ready");
                lines.push(choice(Manage::Install(None), "Update all", said));
            }
        }

        lines.push(Line::Heading("Installed versions".into()));
        for (i, row) in self.rows.iter().enumerate() {
            let versions = match &row.status {
                Some(status) if status.installed.is_empty() => format!("Daemon {}", status.running),
                Some(status) => package_versions(&status.installed),
                None => String::new(),
            };
            lines.push(Line::Release {
                machine: fit.one_line(row.name()),
                versions: fit.one_line(&versions),
                status: fit.one_line(&row.message(self.waiting.contains(&i), installing)),
                action: if installing { None } else { row.action(i, group) },
            });
        }
        lines.extend(self.unlisted(fit));
        if installing {
            return lines;
        }
        if self.rows.first().and_then(|row| row.status.as_ref()).is_some_and(reopen) {
            lines.push(choice(Manage::Reopen, "Reopen Lithium", ""));
        }

        let mut known = self.rows.iter().filter_map(Row::channel);
        if group && let Some(first) = known.next() {
            let shared = known.all(|channel| channel == first).then_some(first);
            lines.push(Line::Heading("Release channel".into()));
            lines.push(channels("Group", None, shared, self.busy()));
        }
        for (i, row) in self.rows.iter().enumerate() {
            if let Some(channel) = row.channel() {
                let name = if group { fit.one_line(row.name()) } else { "Release channel".into() };
                lines.push(channels(&name, Some(i), Some(channel), row.pending.is_some()));
            }
        }
        let (startup, set_startup) = startup;
        let scopes = [Scope::Machine, Scope::Group];
        let value = |scope: Scope| (Mark::Act(set_startup(scope)), scope.name().to_owned());
        lines.push(Line::Heading("Startup".into()));
        lines.push(Line::values(
            "Check for updates on startup",
            scopes.map(value).into(),
            scopes.iter().position(|scope| *scope == startup),
        ));
        lines
    }

    /// Why the machines of the group could not be listed, with the way to ask again, where they could not.
    fn unlisted<A: From<Manage>>(&self, fit: &dyn Fit) -> Vec<Line<A>> {
        let Some(error) = &self.error else { return Vec::new() };
        let mut lines: Vec<Line<A>> = fit.wrapped(error).into_iter().map(Line::Said).collect();
        if !self.busy() {
            lines.push(choice(Manage::Refresh, "Try again", ""));
        }
        lines
    }
}

fn choice<A: From<Manage>>(action: Manage, name: &str, said: impl Into<String>) -> Line<A> {
    Line::Choice { mark: Mark::Act(action.into()), name: name.into(), said: said.into(), chosen: false }
}

/// The release channels as the values of a setting: of the machine at `only`, or of every reachable one.
fn channels<A: From<Manage>>(name: &str, only: Option<usize>, current: Option<Channel>, busy: bool) -> Line<A> {
    if busy {
        let said = current.map_or_else(|| "Mixed".into(), |channel| format!("{channel:?}"));
        return Line::Status { name: name.into(), said };
    }
    let channels = [Channel::Stable, Channel::Dev];
    let value = |channel: Channel| (Mark::Act(Manage::Choose(only, channel).into()), format!("{channel:?}"));
    Line::values(name, channels.map(value).into(), channels.iter().position(|channel| Some(*channel) == current))
}
