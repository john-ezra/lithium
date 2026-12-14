use super::{Act, Answer, Context, Line, Mark, Response, Ticket};
use crate::fit::one_line;
use lithium_client::data::{Channel, ReleaseAction, ReleaseStatus};
use lithium_client::response::machines::MachinesResponse;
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
    rows: Vec<Row>,
    error: Option<String>,
    local_last: bool,
    group_check: GroupCheck,
}

#[derive(Default, PartialEq)]
enum GroupCheck {
    #[default]
    Idle,
    Queued,
    Checking,
    Checked,
}

struct Row {
    machine: Option<String>,
    pending: Option<(Ticket, ReleaseAction)>,
    result: Option<String>,
    status: Result<ReleaseStatus, String>,
}

impl Row {
    fn ask(machine: Option<String>, cx: &mut dyn Context) -> Self {
        let mut row = Row { machine, pending: None, result: None, status: Err("Reading settings…".into()) };
        row.send(ReleaseAction::Status, cx);
        row
    }

    fn install(&mut self, cx: &mut dyn Context) {
        if let Ok(status) = &self.status
            && let Some(update) = &status.update
        {
            self.send(ReleaseAction::Install { target: update.target.clone(), offer: update.offer }, cx);
        }
    }

    fn send(&mut self, action: ReleaseAction, cx: &mut dyn Context) {
        let ticket = cx.daemons().manage_release(self.machine.clone(), action.clone());
        cx.hear(ticket);
        self.result = None;
        self.pending = Some((ticket, action));
    }
}

impl Updates {
    fn busy(&self) -> bool {
        self.listing.is_some() || self.rows.iter().any(|row| row.pending.is_some())
    }

    pub(super) fn refresh_on_entry(&self) -> bool {
        !self.busy()
            && !self
                .rows
                .iter()
                .any(|row| row.result.is_some() || row.status.as_ref().is_ok_and(|s| s.update.is_some()))
    }

    fn advance(&mut self, cx: &mut dyn Context) {
        if self.busy() {
            return;
        }
        if self.local_last {
            self.local_last = false;
            self.rows[0].install(cx);
        } else if self.group_check == GroupCheck::Queued {
            self.group_check = GroupCheck::Checking;
            for row in &mut self.rows {
                row.send(ReleaseAction::Check, cx);
            }
        } else if self.group_check == GroupCheck::Checking {
            self.group_check = GroupCheck::Checked;
        }
    }

    fn installing(&self) -> bool {
        self.rows.iter().any(|row| matches!(row.pending, Some((_, ReleaseAction::Install { .. }))))
    }

    pub fn question(&self, app: &App, action: Manage, width: usize) -> Option<Vec<String>> {
        if action == Manage::Reopen {
            return Some(crate::fit::wrapped(app, "Reopen Lithium? Unsent drafts in this window will be lost.", width));
        }
        let Manage::Install(only) = action else { return None };
        let mut names = Vec::new();
        let mut threads = Vec::new();
        let (mut turns, mut terminals) = (0, 0);
        for (i, row) in self.rows.iter().enumerate() {
            if only.is_some_and(|index| index != i) {
                continue;
            }
            let Ok(status) = &row.status else { continue };
            let Some(update) = &status.update else { continue };
            names.push(format!(
                "{} to {} ({:?})",
                row.machine.as_deref().unwrap_or("this machine"),
                update.target,
                status.channel
            ));
            turns += update.turns;
            terminals += update.terminals;
            threads.extend(update.threads.iter().map(String::as_str));
        }
        if names.is_empty() {
            return None;
        }
        let mut text = format!(
            "Update {}? Restarting ends {turns} active turns and all processes in {terminals} terminals.",
            names.join(", ")
        );
        if !threads.is_empty() {
            threads.truncate(4);
            text.push_str(&format!(" Affected threads include {}.", threads.join(", ")));
        }
        Some(crate::fit::wrapped(app, &one_line(app, &text), width))
    }

    pub fn run(&mut self, app: &App, action: Manage, cx: &mut dyn Context) {
        if self.installing() {
            return;
        }
        match action {
            Manage::Machine(i) => {
                let Some(row) = self.rows.get_mut(i) else { return };
                if row.pending.is_none() {
                    let action = match row.status.as_ref().map(|s| s.channel) {
                        Ok(Channel::Stable) => ReleaseAction::Choose(Channel::Dev),
                        Ok(Channel::Dev) => ReleaseAction::Choose(Channel::Stable),
                        Err(_) => ReleaseAction::Status,
                    };
                    if self.group_check != GroupCheck::Queued {
                        self.group_check = GroupCheck::Idle;
                    }
                    row.send(action, cx);
                }
            }
            Manage::Reopen => {
                let _ = app.proxy().send(crate::Reopen);
            }
            Manage::Check(Some(i)) => {
                if let Some(row) = self.rows.get_mut(i).filter(|r| r.pending.is_none()) {
                    row.send(ReleaseAction::Check, cx);
                }
            }
            Manage::Check(None) => {
                if self.group_check != GroupCheck::Checking {
                    self.group_check = GroupCheck::Queued;
                    self.advance(cx);
                }
            }
            _ if self.busy() => {}
            Manage::Install(Some(i)) => self.rows[i].install(cx),
            Manage::Install(None) => {
                for row in self.rows.iter_mut().skip(1) {
                    row.install(cx);
                }
                self.local_last = self.rows[0].status.as_ref().is_ok_and(|s| s.update.is_some());
                self.advance(cx);
            }
            Manage::Refresh => {
                self.group_check = GroupCheck::Idle;
                self.error = None;
                self.rows = vec![Row::ask(None, cx)];
                let ticket = cx.daemons().list_machines();
                cx.hear(ticket);
                self.listing = Some(ticket);
            }
            Manage::All(channel) => {
                self.group_check = GroupCheck::Idle;
                for target in &mut self.rows {
                    if target.status.is_ok() {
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
                self.rows.extend(members.iter().map(|member| Row::ask(Some(member.name.clone()), cx)));
            } else {
                self.error = Some(failure());
            }
            self.advance(cx);
            return true;
        }
        let Some(row) = self.rows.iter_mut().find(|row| row.pending.as_ref().is_some_and(|(t, _)| *t == ticket)) else {
            return false;
        };
        let (_, action) = row.pending.take().unwrap();
        match answer {
            Answer::Response(Response::Machines(MachinesResponse::Release(status))) => {
                row.result = match action {
                    ReleaseAction::Install { .. } => Some(format!("Updated to {}", status.running)),
                    ReleaseAction::Check if status.update.is_none() => Some("No newer compatible release".into()),
                    _ => None,
                };
                row.status = Ok(status.clone());
            }
            _ if matches!(action, ReleaseAction::Check | ReleaseAction::Install { .. }) && row.status.is_ok() => {
                if let Ok(status) = &mut row.status {
                    status.update = None;
                }
                row.result = Some(failure());
            }
            _ => row.status = Err(failure()),
        }
        self.advance(cx);
        true
    }

    pub(super) fn lines(&self, app: &App, lines: &mut Vec<Line>, width: usize) {
        let choice = |action, name: &str, said: String| Line::Choice {
            mark: Mark::Act(Act::Manage(action)),
            name: name.into(),
            said,
            chosen: false,
        };
        let busy = self.busy();
        let installing = self.installing();
        let group = self.rows.len() > 1;
        let scope = if busy {
            match self.group_check {
                GroupCheck::Idle | GroupCheck::Checked => "Waiting for machines…",
                GroupCheck::Queued => "Check queued…",
                GroupCheck::Checking => "Checking…",
            }
        } else if group {
            "Each machine’s own channel"
        } else {
            "On this machine"
        };
        if !installing {
            lines.push(choice(Manage::Check(None), "Check for updates", scope.into()));
        }
        let ready = self.rows.iter().filter(|r| r.status.as_ref().is_ok_and(|s| s.update.is_some())).count();
        if group && self.group_check == GroupCheck::Checked && !busy && ready > 0 {
            lines.push(choice(
                Manage::Install(None),
                "Update all",
                format!("{ready} of {} machines ready", self.rows.len()),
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
                Ok(status) => {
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
                            crate::fit::wrapped(app, &one_line(app, result), width.saturating_sub(2))
                                .into_iter()
                                .map(Line::Said),
                        );
                    }
                    if !installing && row.pending.is_none() {
                        if let Some(update) = &status.update
                            && !busy
                        {
                            lines.push(choice(Manage::Install(Some(i)), "Update", one_line(app, &update.target)));
                        } else if group {
                            lines.push(choice(Manage::Check(Some(i)), "Check", "Check this machine only".into()));
                        }
                        if row.machine.is_none() && status.running != env!("CARGO_PKG_VERSION") {
                            lines.push(choice(Manage::Reopen, "Reopen Lithium", "Use the installed interface".into()));
                        }
                    }
                }
                Err(why) if installing => {
                    lines.push(Line::Heading(name));
                    lines.push(Line::Said(one_line(app, why)));
                }
                Err(why) => {
                    lines.push(Line::Heading(name));
                    lines.push(choice(
                        Manage::Machine(i),
                        if row.pending.is_some() { "Reading…" } else { "Retry" },
                        one_line(app, why),
                    ));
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
