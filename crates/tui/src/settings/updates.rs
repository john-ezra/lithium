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
}

#[derive(Default)]
pub struct Updates {
    listing: Option<Ticket>,
    rows: Vec<Row>,
    error: Option<String>,
}

struct Row {
    machine: Option<String>,
    pending: Option<Ticket>,
    status: Result<ReleaseStatus, String>,
}

impl Row {
    fn ask(machine: Option<String>, cx: &mut dyn Context) -> Self {
        let mut row = Row { machine, pending: None, status: Err("Reading settings…".into()) };
        row.send(ReleaseAction::Status, cx);
        row
    }

    fn send(&mut self, action: ReleaseAction, cx: &mut dyn Context) {
        let ticket = cx.daemons().manage_release(self.machine.clone(), action);
        cx.hear(ticket);
        self.pending = Some(ticket);
    }
}

impl Updates {
    fn busy(&self) -> bool {
        self.listing.is_some() || self.rows.iter().any(|row| row.pending.is_some())
    }

    pub fn run(&mut self, action: Manage, cx: &mut dyn Context) {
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
        let Some(row) = self.rows.iter_mut().find(|row| row.pending == Some(ticket)) else { return false };
        row.pending = None;
        row.status = match answer {
            Answer::Response(Response::Machines(MachinesResponse::Release(status))) => Ok(status.clone()),
            _ => Err(failure()),
        };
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
                    let said = if row.pending.is_some() { "Saving…".into() } else { format!("Switch to {next}") };
                    lines.push(choice(Manage::Machine(i), current, said));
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
