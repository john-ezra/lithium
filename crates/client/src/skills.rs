//! A group choice refers to stable members. Local machine names are for display and routing only.
use crate::daemons::Daemons;
use crate::data::{Availability, Configuration, DistributionChange, MemberId, SkillDistribution};
use crate::machine::Machine;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub machine: Option<Machine>,
    pub name: String,
    pub id: Option<MemberId>,
    pub worker: bool,
    pub switched_off: bool,
    pub availability: Result<Availability, &'static str>,
}

impl Daemons {
    pub fn skill_destinations(&self) -> Vec<Destination> {
        let group = self.machines_listed();
        let machines = self.machines();
        let identity = |alias: Option<&str>| {
            group?.member_names.iter().find(|(_, name)| name.as_deref() == alias).map(|(id, _)| id.clone())
        };
        let mut rows = vec![Destination {
            machine: Some(Machine::HERE),
            name: group.and_then(|g| g.local_name.clone()).unwrap_or_else(|| "This machine".into()),
            id: identity(None),
            switched_off: false,
            worker: machines.is_worker(Machine::HERE),
            availability: Ok(Availability::Online),
        }];
        if let Some(group) = group {
            rows.extend(group.members.iter().map(|member| Destination {
                machine: machines.named(&member.name),
                name: member.name.clone(),
                id: identity(Some(&member.name)),
                switched_off: member.off,
                worker: member.kind == crate::data::MachineKind::Worker,
                availability: if member.off {
                    Err("Switched off here")
                } else if !member.can_be_dialed() {
                    Err("No direct address")
                } else {
                    Ok(member.availability())
                },
            }));
        }
        rows
    }
}

impl Destination {
    pub fn can_inspect(&self) -> bool {
        self.machine.is_some() && matches!(self.availability, Ok(Availability::Online | Availability::Unknown))
    }

    pub fn enabled(&self, plan: &SkillDistribution) -> bool {
        self.id.as_ref().is_some_and(|id| plan.enabled.contains(id))
    }

    pub fn source(&self, plan: &SkillDistribution) -> bool {
        self.id.is_some() && self.id == plan.source
    }

    pub fn accepts(&self, status: &Configuration) -> bool {
        status.report.as_ref().is_some_and(|report| report.member == self.id)
    }

    pub fn toggle(&self, change: &mut DistributionChange) {
        if let Some(id) = &self.id
            && !self.source(&change.desired)
            && !change.desired.enabled.remove(id)
            && !self.switched_off
        {
            change.desired.enabled.insert(id.clone());
        }
    }
}
