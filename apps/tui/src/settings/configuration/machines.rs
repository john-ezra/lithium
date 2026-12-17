use super::{Action, AgentSettings, Context, Line, choice};
use crate::fit::one_line;
use crate::machines::{self, THIS_MACHINE};
use crate::settings::availability;
use lithium_client::data::Availability;
use lithium_client::machine::Machine;
use lithium_client::revision::Revision;
use opentui::prelude::App;

#[derive(Default)]
pub(super) enum Target {
    #[default]
    Local,
    Choose(Revision, Vec<Row>),
    Selected(Machine, String),
}

pub(super) struct Row {
    machine: Option<Machine>,
    name: String,
    detail: &'static str,
}

impl Target {
    pub(super) fn path(&self, path: &str) -> String {
        match self.remote() {
            Some(_) => path.to_owned(),
            None => crate::fit::folder_as_shown(path, std::env::var("HOME").ok().as_deref()),
        }
    }

    pub(super) fn name(&self) -> Option<&str> {
        match self {
            Self::Selected(_, name) => Some(name),
            _ => None,
        }
    }

    pub(super) fn remote(&self) -> Option<&str> {
        match self {
            Self::Selected(machine, name) if *machine != Machine::HERE => Some(name),
            _ => None,
        }
    }
}

impl AgentSettings {
    pub(in crate::settings) fn machine(&self) -> Machine {
        match self.target {
            Target::Selected(machine, _) => machine,
            _ => Machine::HERE,
        }
    }

    pub(in crate::settings) fn title(&self, app: &App) -> String {
        match self.target.name() {
            Some(name) => format!("{} · Agent configuration", one_line(app, name)),
            None => "Agent configuration".into(),
        }
    }

    pub(in crate::settings) fn selected(&self) -> bool {
        matches!(self.target, Target::Selected(..))
    }

    pub(in crate::settings) fn follow_group(&mut self, cx: &mut dyn Context) {
        if let Target::Choose(revision, _) = self.target
            && revision != cx.daemons().group_told().0
        {
            self.target = Target::picker(cx);
        }
    }
}

impl Target {
    fn picker(cx: &mut dyn Context) -> Self {
        let revision = cx.daemons().group_told().0;
        let machines = cx.daemons().machines();
        let group = cx.daemons().machines_listed();
        let mut rows = vec![Row {
            machine: Some(Machine::HERE),
            name: group.and_then(|g| g.local_name.clone()).unwrap_or_else(|| THIS_MACHINE.to_owned()),
            detail: if group.is_some_and(|g| g.local_name.is_some()) { THIS_MACHINE } else { "" },
        }];
        if let Some(group) = group {
            for member in &group.members {
                let detail = match availability(member) {
                    Ok(Availability::Offline) => "Offline · Retry",
                    Ok(now) => machines::availability(now),
                    Err(reason) => reason,
                };
                rows.push(Row { machine: machines.named(&member.name), name: member.name.clone(), detail });
            }
        } else {
            for machine in machines.all().into_iter().filter(|m| *m != Machine::HERE) {
                rows.push(Row { machine: Some(machine), name: machines.name(machine), detail: "Check connection" });
            }
        }
        Target::Choose(revision, rows)
    }

    pub(super) fn open(cx: &mut dyn Context) -> Self {
        match Self::picker(cx) {
            Self::Choose(_, rows) if rows.len() == 1 => Self::Local,
            picker => picker,
        }
    }

    pub(super) fn select(&mut self, machine: Machine) {
        if let Target::Choose(_, rows) = self
            && let Some(row) = rows.iter().find(|row| row.machine == Some(machine))
        {
            *self = Target::Selected(machine, row.name.clone());
        }
    }

    pub(super) fn lines(app: &App, lines: &mut Vec<Line>, rows: &[Row]) {
        lines.push(Line::Heading("Choose a machine".into()));
        for row in rows {
            let name = one_line(app, &row.name);
            if let Some(machine) = row.machine {
                lines.push(choice(Action::Select(machine), &name, row.detail, false));
            } else {
                lines.push(Line::Said(format!("{name} · {}", row.detail)));
            }
        }
    }
}
