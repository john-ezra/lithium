use super::{Act, Answer, Context, Line, Mark, Response, Ticket, availability};
use crate::feature::Ask;
use crate::fit::one_line;
use lithium_client::daemons::Daemons;
use lithium_client::data::{Availability, Channel, Member, ReleaseAction, ReleaseStatus};
use lithium_client::link::Outage;
use lithium_client::machine::Machine;
use lithium_client::response::machines::MachinesResponse;
use lithium_client::revision::Revision;
use opentui::prelude::App;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manage {
    Refresh,
    Machine(usize),
    All(Channel),
    Check(Option<usize>),
    Install(Option<usize>),
    Reopen,
}

#[derive(Default)]
pub struct Updates {
    listing: Option<Ticket>,
    group_check: bool,
    /// The telling of the group the rows follow, and the machines then [`apart`].
    listed: (Revision, Vec<String>),
    rows: Vec<Row>,
    error: Option<String>,
    local_last: bool,
}

enum Outcome {
    Said(String),
    NotUpdated(String),
}

impl Outcome {
    fn said(&self) -> &str {
        match self {
            Self::Said(said) | Self::NotUpdated(said) => said,
        }
    }
}

struct Row {
    machine: Option<String>,
    pending: Option<(Ticket, ReleaseAction)>,
    check_after: bool,
    selected: bool,
    result: Option<Outcome>,
    availability: Result<Availability, &'static str>,
    status: Option<ReleaseStatus>,
}

impl Row {
    fn ask(member: Option<&Member>, cx: &mut dyn Context) -> Self {
        let mut row = Row {
            machine: member.map(|m| m.name.clone()),
            pending: None,
            check_after: false,
            selected: false,
            result: None,
            availability: member.map_or(Ok(Availability::Online), |member| reached(member, &apart(cx.daemons()))),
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
    fn observe(&mut self, now: Result<Availability, &'static str>, cx: &mut dyn Context) {
        let was = std::mem::replace(&mut self.availability, now);
        if was == now || matches!(self.pending, Some((_, ReleaseAction::Install { .. }))) {
            return;
        }
        if !self.can_ask() {
            if let Some((ticket, _)) = self.pending.take() {
                cx.stop_hearing(ticket);
            }
            self.status = None;
            self.check_after = false;
            return;
        }
        if now == Ok(Availability::Unknown) && self.ready() {
            self.status = None;
        }
        if self.status.is_none() && self.pending.is_none() {
            self.send(ReleaseAction::Status, cx);
        }
    }

    fn check(&mut self, cx: &mut dyn Context) {
        match self.pending {
            Some((_, ReleaseAction::Status | ReleaseAction::Choose(_))) => self.check_after = true,
            None if self.status.is_some() => self.send(ReleaseAction::Check, cx),
            _ => {}
        }
    }

    fn ready(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.update.is_some())
    }

    fn install(&mut self, cx: &mut dyn Context) {
        if let Some(status) = &self.status
            && let Some(update) = &status.update
        {
            self.send(ReleaseAction::Install { target: update.target.clone(), offer: update.offer }, cx);
        }
    }

    fn send(&mut self, action: ReleaseAction, cx: &mut dyn Context) {
        let ticket = cx.daemons().manage_release(self.machine.clone(), action.clone());
        cx.hear(ticket);
        if let Some(status) = &mut self.status {
            status.update = None;
        }
        self.result = None;
        self.pending = Some((ticket, action));
    }
}

/// The machines whose daemons speak another protocol than this interface, and so are up, though no daemon of this one's
/// protocol holds a link to them and the group may say they are offline.
fn apart(daemons: &Daemons) -> Vec<String> {
    let machines = daemons.machines();
    let outage = |machine| daemons.down(machine).map(|down| down.outage);
    let apart = |machine: &Machine| matches!(outage(*machine), Some(Outage::Older | Outage::Newer));
    machines.all().into_iter().filter(apart).map(|machine| machines.name(machine)).collect()
}

fn reached(member: &Member, apart: &[String]) -> Result<Availability, &'static str> {
    availability(member).map(|said| if apart.contains(&member.name) { Availability::Online } else { said })
}

impl Updates {
    fn busy(&self) -> bool {
        self.listing.is_some() || self.rows.iter().any(|row| row.pending.is_some())
    }

    pub(super) fn refresh_on_entry(&self) -> bool {
        !self.busy() && !self.rows.iter().any(|row| row.result.is_some() || row.ready())
    }

    pub(super) fn look(&mut self, cx: &mut dyn Context) {
        if self.busy() {
            return;
        }
        self.refresh(cx);
        self.group_check = true;
        self.rows[0].check(cx);
    }

    fn refresh(&mut self, cx: &mut dyn Context) {
        self.group_check = false;
        self.listed = (cx.daemons().group_told().0, apart(cx.daemons()));
        self.error = None;
        self.rows = vec![Row::ask(None, cx)];
        let ticket = cx.daemons().list_machines();
        cx.hear(ticket);
        self.listing = Some(ticket);
    }

    /// What became of each other machine whose update failed, for the interface that takes this one's place to say.
    pub fn not_updated(&self) -> Vec<String> {
        let failed = self.rows.iter().filter_map(|row| match (&row.machine, &row.result) {
            (Some(machine), Some(Outcome::NotUpdated(why))) => Some(format!("{machine} was not updated: {why}")),
            _ => None,
        });
        failed.collect()
    }

    pub(super) fn follow_group(&mut self, cx: &mut dyn Context) {
        let told = (cx.daemons().group_told().0, apart(cx.daemons()));
        if self.listed == told || self.listing.is_some() {
            return;
        }
        self.listed = told;
        for row in &mut self.rows {
            let Some(name) = &row.machine else { continue };
            let Some(group) = cx.daemons().machines_listed() else { return };
            let member = group.members.iter().find(|member| &member.name == name);
            let now = member.map_or(Err("No longer in this group"), |member| reached(member, &self.listed.1));
            row.observe(now, cx);
        }
    }

    fn finish_remote_installs(&mut self, cx: &mut dyn Context) {
        if self.local_last && !self.installing() {
            self.local_last = false;
            self.rows[0].install(cx);
        }
    }

    fn installing(&self) -> bool {
        self.rows.iter().any(|row| matches!(row.pending, Some((_, ReleaseAction::Install { .. }))))
    }

    // A lost connection can withdraw an offer, but a late answer cannot add a restart to the question.
    pub(super) fn select(&mut self, only: Option<usize>) {
        for (i, row) in self.rows.iter_mut().enumerate() {
            row.selected = only.is_none_or(|index| index == i) && row.ready();
        }
    }

    pub fn question(&self, app: &App, action: Manage, width: usize) -> Option<Vec<String>> {
        let Manage::Install(only) = action else { return None };
        let mut names = Vec::new();
        let mut skipped = Vec::new();
        let mut threads = Vec::new();
        let (mut turns, mut terminals) = (0, 0);
        for row in &self.rows {
            let name = row.machine.as_deref().unwrap_or("this machine");
            let Some(ReleaseStatus { channel, update: Some(update), .. }) =
                row.status.as_ref().filter(|_| row.selected)
            else {
                skipped.push(name);
                continue;
            };
            names.push(format!("{name} to {} ({channel:?})", update.target));
            turns += update.turns;
            terminals += update.terminals;
            threads.extend(update.threads.iter().map(String::as_str));
        }
        if names.is_empty() {
            return None;
        }
        let turn = if turns == 1 { "turn" } else { "turns" };
        let terminal = if terminals == 1 { "terminal" } else { "terminals" };
        let mut text = format!(
            "Update {}? Restarting ends {turns} active {turn} and all processes in {terminals} {terminal}.",
            names.join(", ")
        );
        if only.is_none() && !skipped.is_empty() {
            text.push_str(&format!(" Skipping {}.", skipped.join(", ")));
        }
        if !threads.is_empty() {
            threads.truncate(4);
            text.push_str(&format!(" Affected threads include {}.", threads.join(", ")));
        }
        if self.rows.iter().any(|row| row.selected && row.machine.is_none()) {
            text.push_str(" Lithium then reopens where you are, and keeps what you typed.");
        }
        Some(crate::fit::wrapped(app, &one_line(app, &text), width))
    }

    pub fn run(&mut self, action: Manage, cx: &mut dyn Context) {
        if self.installing() {
            return;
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
                            row.check_after = self.group_check;
                            ReleaseAction::Status
                        }
                        None => return,
                    };
                    row.send(action, cx);
                }
            }
            Manage::Reopen => cx.queue(Ask::Reopen),
            Manage::Check(Some(i)) => {
                if let Some(row) = self.rows.get_mut(i) {
                    row.check(cx);
                }
            }
            Manage::Check(None) => {
                self.group_check = true;
                for row in &mut self.rows {
                    row.check(cx);
                }
            }
            Manage::Install(_) => {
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

    pub fn heard(&mut self, ticket: Ticket, answer: &Answer, cx: &mut dyn Context) -> bool {
        let failure = || match answer {
            Answer::Response(Response::Refused(reason) | Response::Machines(MachinesResponse::Unanswered(reason))) => {
                reason.clone()
            }
            _ => "No reply. Refresh to check.".into(),
        };
        if self.listing == Some(ticket) {
            self.listing = None;
            if let Answer::Response(Response::Machines(MachinesResponse::Machines { members, .. })) = answer {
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
        let Some(row) = self.rows.iter_mut().find(|row| row.pending.as_ref().is_some_and(|(t, _)| *t == ticket)) else {
            return false;
        };
        let (_, action) = row.pending.take().unwrap();
        match answer {
            Answer::Response(Response::Machines(MachinesResponse::Release(status))) => {
                row.result = match action {
                    ReleaseAction::Install { .. } => {
                        if row.machine.is_none() && status.running != env!("CARGO_PKG_VERSION") {
                            cx.queue(Ask::Reopen);
                        }
                        Some(Outcome::Said(format!("Updated to {}", status.running)))
                    }
                    ReleaseAction::Check if status.update.is_none() => {
                        Some(Outcome::Said("No newer compatible release".into()))
                    }
                    _ => None,
                };
                row.status = Some(status.clone());
            }
            _ => {
                if matches!(action, ReleaseAction::Choose(_)) {
                    row.status = None;
                }
                row.result = Some(match action {
                    ReleaseAction::Install { .. } => Outcome::NotUpdated(failure()),
                    _ => Outcome::Said(failure()),
                });
            }
        }
        if std::mem::take(&mut row.check_after) {
            row.check(cx);
        }
        self.finish_remote_installs(cx);
        true
    }

    pub(super) fn lines(&self, app: &App, lines: &mut Vec<Line>, width: usize, confirming_all: bool) {
        let choice = |action, name: &str, said: String| Line::Choice {
            mark: Mark::Act(Act::Manage(action)),
            name: name.into(),
            said,
            chosen: false,
        };
        let busy = self.busy();
        let installing = self.installing();
        let group = self.rows.len() > 1;
        let scope =
            if self.rows.iter().any(|row| row.check_after || matches!(row.pending, Some((_, ReleaseAction::Check)))) {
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
            lines.push(Line::Said("Updating… Keep Lithium open until the restarts finish.".into()));
        } else if !busy {
            lines.push(choice(Manage::Refresh, "Refresh", "Read versions and channels".into()));
        }
        if let Some(error) = &self.error {
            lines.push(Line::Said(one_line(app, error)));
        }
        for (i, row) in self.rows.iter().enumerate() {
            let name = one_line(app, row.machine.as_deref().unwrap_or("This machine"));
            match &row.status {
                Some(status) => {
                    let (current, next) = match status.channel {
                        Channel::Stable => ("Stable", "Dev"),
                        Channel::Dev => ("Dev", "Stable"),
                    };
                    let version = one_line(app, &status.running);
                    lines.push(Line::Heading(format!("{name} · {version}")));
                    let said = match &row.pending {
                        Some((_, ReleaseAction::Check)) => "Checking…".into(),
                        Some((_, ReleaseAction::Install { .. })) => "Installing and waiting for restart…".into(),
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
                        lines.extend(
                            crate::fit::wrapped(app, &one_line(app, result.said()), width.saturating_sub(2))
                                .into_iter()
                                .map(Line::Said),
                        );
                    }
                    if !installing && row.pending.is_none() {
                        if let Some(update) = &status.update {
                            lines.push(choice(Manage::Install(Some(i)), "Update", one_line(app, &update.target)));
                        } else if group {
                            lines.push(choice(Manage::Check(Some(i)), "Check", "Check this machine only".into()));
                        }
                        if row.machine.is_none() && status.running != env!("CARGO_PKG_VERSION") {
                            lines.push(choice(Manage::Reopen, "Reopen Lithium", "Use the installed interface".into()));
                        }
                    }
                }
                None => {
                    lines.push(Line::Heading(name));
                    if let Err(why) = row.availability {
                        lines.push(Line::Said(why.into()));
                    } else if row.check_after {
                        lines.push(Line::Said("Checking in background…".into()));
                    } else if row.pending.is_some() {
                        lines.push(Line::Said("Reading settings…".into()));
                    } else {
                        let why = one_line(app, row.result.as_ref().map_or("Offline", Outcome::said));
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
    }
}

#[cfg(test)]
mod tests {
    use crate::conversation::ARM_AFTER;
    use crate::testing::{in_settings, machine_requests, mark, screen_of_height, settled};
    use lithium_client::link::MachinesReply;
    use lithium_protocol::machines::{
        Channel, MachineKind, MachinesAnswer, MachinesRequest, Member, ReleaseAction, ReleaseStatus, UpdateOffer,
    };

    #[test]
    fn update_all_never_restarts_a_machine_that_answered_after_confirmation_opened() {
        let (app, _) = screen_of_height(36);
        let reply = |asked, answer| {
            let (request, _) = machine_requests().into_iter().find(|(_, req)| *req == asked).unwrap();
            app.proxy().send(MachinesReply { request, answer: Ok(answer) }).unwrap();
            settled(&app);
        };
        let release = |machine, action, update| {
            let status = ReleaseStatus { running: "1.0.0".into(), channel: Channel::Stable, update };
            reply(MachinesRequest::Release { machine, action }, MachinesAnswer::Release { status });
        };
        let offer =
            |offer| Some(UpdateOffer { target: "1.1.0".into(), offer, turns: 1, terminals: 0, threads: vec![] });
        let other = Member {
            name: "Other".into(),
            addresses: vec!["192.0.2.7:7300".parse().unwrap()],
            kind: MachineKind::Both,
            off: false,
            connected: false,
            other_links: None,
            last_connected: None,
        };
        in_settings(&app, &["Updates"]);
        reply(
            MachinesRequest::List,
            MachinesAnswer::Machines { members: vec![other], dialed_at: vec![], codes: vec![] },
        );
        release(None, ReleaseAction::Status, None);
        release(Some("Other".into()), ReleaseAction::Status, None);
        app.press("enter");
        release(None, ReleaseAction::Check, offer(1));
        mark(&app, "Update all");
        app.press("enter");
        release(Some("Other".into()), ReleaseAction::Check, offer(2));
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let installs: Vec<_> = machine_requests()
            .into_iter()
            .filter_map(|(_, request)| match request {
                MachinesRequest::Release { machine, action: ReleaseAction::Install { offer, .. } } => {
                    Some((machine, offer))
                }
                _ => None,
            })
            .collect();
        assert_eq!(installs, [(None, 1)]);
    }
}
