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
    Check,
    Install(usize),
    Reopen,
}

#[derive(Default)]
pub struct Updates {
    listing: Option<Ticket>,
    rows: Vec<Row>,
    error: Option<String>,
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

    pub fn question(&self, app: &App, action: Manage, width: usize) -> Option<Vec<String>> {
        if action == Manage::Reopen {
            return Some(crate::fit::wrapped(app, "Reopen Lithium? Unsent drafts in this window will be lost.", width));
        }
        let Manage::Install(i) = action else { return None };
        let status = self.rows.get(i)?.status.as_ref().ok()?;
        let update = status.update.as_ref()?;
        let mut text = format!(
            "Install {} and restart this machine’s daemon? This ends {} active turns and all processes in {} terminals.",
            update.target, update.turns, update.terminals
        );
        if !update.threads.is_empty() {
            text.push_str(&format!(" Affected threads include {}.", one_line(app, &update.threads.join(", "))));
        }
        Some(crate::fit::wrapped(app, &text, width))
    }

    pub fn run(&mut self, app: &App, action: Manage, cx: &mut dyn Context) {
        match action {
            Manage::Machine(i) => {
                let Some(row) = self.rows.get_mut(i) else { return };
                if row.pending.is_none() {
                    let action = match row.status.as_ref().map(|s| s.channel) {
                        Ok(Channel::Stable) => ReleaseAction::Choose(Channel::Dev),
                        Ok(Channel::Dev) => ReleaseAction::Choose(Channel::Stable),
                        Err(_) => ReleaseAction::Status,
                    };
                    row.send(action, cx);
                }
            }
            Manage::Reopen => {
                let _ = app.proxy().send(crate::Reopen);
            }
            Manage::Check => {
                if let Some(row) = self.rows.first_mut().filter(|r| r.pending.is_none() && r.status.is_ok()) {
                    row.send(ReleaseAction::Check, cx);
                }
            }
            Manage::Install(i) => {
                if let Some(row) = self.rows.get_mut(i).filter(|r| r.pending.is_none())
                    && let Ok(status) = &row.status
                    && let Some(update) = &status.update
                {
                    row.send(ReleaseAction::Install { target: update.target.clone(), offer: update.offer }, cx);
                }
            }
            _ if self.busy() => {}
            Manage::Refresh => {
                self.error = None;
                self.rows = vec![Row::ask(None, cx)];
                let ticket = cx.daemons().list_machines();
                cx.hear(ticket);
                self.listing = Some(ticket);
            }
            Manage::All(channel) => {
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
        true
    }

    pub(super) fn lines(&self, app: &App, lines: &mut Vec<Line>) {
        let choice = |action, name: &str, said: String| Line::Choice {
            mark: Mark::Act(Act::Manage(action)),
            name: name.into(),
            said,
            chosen: false,
        };
        let busy = self.busy();
        lines.push(choice(Manage::Check, "Check for updates", "On this machine".into()));
        if busy {
            lines.push(Line::Said("Waiting for machines…".into()));
        } else {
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
                        None => format!("Switch to {next}"),
                    };
                    lines.push(choice(Manage::Machine(i), current, said));
                    if let Some(result) = &row.result {
                        lines.push(Line::Said(one_line(app, result)));
                    }
                    if row.pending.is_none() {
                        if let Some(update) = &status.update {
                            lines.push(choice(Manage::Install(i), "Update", one_line(app, &update.target)));
                        }
                        if row.machine.is_none() && status.running != env!("CARGO_PKG_VERSION") {
                            lines.push(choice(Manage::Reopen, "Reopen Lithium", "Use the installed interface".into()));
                        }
                    }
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
        if !busy && self.rows.len() > 1 {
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
