//! The updates page's rules are the client library's, in [`lithium_client::settings::Updates`]; this carries what they
//! ask to this interface's daemons and hears the answers for them.

use super::{Answer, Context};
use crate::feature::Ask;
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::data::{Member, ReleaseAction};
use lithium_client::link::Outage;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::revision::Revision;
use lithium_client::settings::Releases;

pub use lithium_client::settings::Manage;

pub type Updates = lithium_client::settings::Updates<Ticket>;

/// What the page asks of the daemons, through the interface's own.
pub struct Releasing<'a>(pub &'a mut dyn Context);

impl Releases for Releasing<'_> {
    type Ticket = Ticket;

    fn manage_release(&mut self, machine: Option<String>, action: ReleaseAction) -> Ticket {
        let ticket = self.0.daemons().manage_release(machine, action);
        self.0.hear(ticket);
        ticket
    }

    fn list_machines(&mut self) -> Ticket {
        let ticket = self.0.daemons().list_machines();
        self.0.hear(ticket);
        ticket
    }

    fn stop_hearing(&mut self, ticket: Ticket) {
        self.0.stop_hearing(ticket);
    }

    fn reopen(&mut self) {
        self.0.queue(Ask::Reopen);
    }

    fn group_told(&mut self) -> Revision {
        self.0.daemons().group_told().0
    }

    fn members(&mut self) -> Option<Vec<Member>> {
        self.0.daemons().machines_listed().map(|group| group.members.clone())
    }

    fn apart(&mut self) -> Vec<String> {
        apart(self.0.daemons())
    }
}

/// The daemon's answer, where it gave one.
pub fn answered(answer: &Answer) -> Option<&Response> {
    match answer {
        Answer::Response(response) => Some(response),
        _ => None,
    }
}

fn apart(daemons: &Daemons) -> Vec<String> {
    let machines = daemons.machines();
    let outage = |machine| daemons.down(machine).map(|down| down.outage);
    let apart = |machine: &Machine| matches!(outage(*machine), Some(Outage::Older | Outage::Newer));
    machines.all().into_iter().filter(apart).map(|machine| machines.name(machine)).collect()
}

#[cfg(test)]
mod tests {
    use crate::testing::{in_settings, machine_requests, mark, screen_of_height, settled};
    use lithium_client::link::MachinesReply;
    use lithium_protocol::machines::{
        Channel, MachineKind, MachinesAnswer, MachinesRequest, Member, ReleaseAction, ReleaseStatus, UpdateOffer,
    };
    use opentui::testing::TestApp;

    fn reply(app: &TestApp, asked: MachinesRequest, answer: MachinesAnswer) {
        let (request, _) = machine_requests().into_iter().rfind(|(_, req)| *req == asked).unwrap();
        app.proxy().send(MachinesReply { request, answer: Ok(answer) }).unwrap();
        settled(app);
    }

    fn other() -> Member {
        Member {
            name: "Other".into(),
            addresses: vec!["192.0.2.7:7300".parse().unwrap()],
            kind: MachineKind::Both,
            off: false,
            connected: false,
            other_links: None,
            last_connected: None,
        }
    }

    #[test]
    fn a_group_check_reaches_an_apparently_offline_machine_once_even_if_its_older_protocol_is_seen_twice() {
        use crate::testing::{FromMachine, among, earlier, thread_page};
        use lithium_client::link::{Disconnected, Outage};
        use lithium_client::machine::Machine;
        use lithium_protocol::{GroupUpdate, MachinesListed};

        let (app, machines, _) = among(80, 36, thread_page(earlier()), &["Other"], |_| Machine::HERE);
        let members = vec![Member { other_links: Some(vec![]), ..other() }];
        app.proxy()
            .send(GroupUpdate::Machines(MachinesListed { members: members.clone(), ..Default::default() }))
            .unwrap();
        settled(&app);
        app.press("ctrl+alt+u");
        settled(&app);
        reply(&app, MachinesRequest::List, MachinesAnswer::Machines { members, dialed_at: vec![], codes: vec![] });
        let disconnected = |outage| {
            app.proxy()
                .send(FromMachine {
                    machine: machines.named("Other").unwrap(),
                    said: Disconnected { reason: "Cannot open threads".into(), outage },
                })
                .unwrap();
            settled(&app);
        };
        let on_other = |action| MachinesRequest::Release { machine: Some("Other".into()), action };
        let answer = |action| {
            let status =
                ReleaseStatus { installed: vec![], running: "1.0.0".into(), channel: Channel::Stable, update: None };
            reply(&app, on_other(action), MachinesAnswer::Release { status });
        };
        disconnected(Outage::Older);
        answer(ReleaseAction::Status);
        answer(ReleaseAction::Check);
        disconnected(Outage::Retrying);
        disconnected(Outage::Older);
        answer(ReleaseAction::Status);

        let checks = machine_requests().into_iter().filter(|(_, request)| *request == on_other(ReleaseAction::Check));
        assert_eq!(checks.count(), 1);
    }

    #[test]
    fn update_all_never_restarts_a_machine_that_answered_after_confirmation_opened() {
        let (app, _) = screen_of_height(36);
        let release = |machine, action, update| {
            let status = ReleaseStatus { installed: vec![], running: "1.0.0".into(), channel: Channel::Stable, update };
            reply(&app, MachinesRequest::Release { machine, action }, MachinesAnswer::Release { status });
        };
        let offer = |offer| {
            Some(UpdateOffer {
                changes: vec![],
                affected: vec![],
                target: "1.1.0".into(),
                offer,
                turns: 1,
                terminals: 0,
                threads: vec![],
            })
        };
        in_settings(&app, &["Updates"]);
        reply(
            &app,
            MachinesRequest::List,
            MachinesAnswer::Machines { members: vec![other()], dialed_at: vec![], codes: vec![] },
        );
        release(None, ReleaseAction::Status, None);
        release(Some("Other".into()), ReleaseAction::Status, None);
        app.press("enter");
        release(None, ReleaseAction::Check, offer(1));
        mark(&app, "Update all");
        app.press("enter");
        release(Some("Other".into()), ReleaseAction::Check, offer(2));
        app.press("right");
        app.press("enter");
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
