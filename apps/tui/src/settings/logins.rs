use super::{Context, Host, Machine, Model, Ticket, one_line};
use lithium_client::daemons::Daemons;
use lithium_client::data::SendId;
use lithium_client::settings::logins::{self, Provider, Request};
use opentui::prelude::App;

pub(super) struct SigningIn<'a>(pub &'a mut dyn Context);

impl Provider for SigningIn<'_> {
    type Ticket = Ticket;

    fn ask(&mut self, machine: Machine, request: Request) -> Option<Ticket> {
        let daemons = self.0.daemons();
        let ticket = match request {
            Request::Status(agent) => daemons.provider_login_status(machine, agent),
            Request::Start(agent) => daemons.provider_login(machine, agent),
            Request::Add(change) => daemons.change_account(machine, change),
        }
        .ok()?;
        self.0.hear(ticket);
        Some(ticket)
    }

    fn input(&mut self, machine: Machine, session: SendId, bytes: Vec<u8>) {
        _ = self.0.daemons().provider_login_input(machine, session, bytes);
    }

    fn stop(&mut self, ticket: Ticket) {
        self.0.stop_hearing(ticket);
    }
}

pub(super) fn agent(model: &Model) -> Option<String> {
    let agent = model.agent()?;
    let offer = model.offered(model.on())?;
    offer.accounts.iter().any(|a| a.id == agent && logins::available(a)).then_some(agent)
}

pub(crate) fn hosts(app: &App, daemons: &Daemons, on: Machine) -> Vec<Host> {
    let machines = daemons.machines();
    let mut all = machines.all();
    all.sort_by_key(|machine| *machine != on);
    all.into_iter()
        .map(|machine| {
            let up = daemons.up(machine);
            let held = machine == Machine::HERE || daemons.thread_list().read().listed.contains(&machine);
            Host {
                machine,
                name: if machine == Machine::HERE {
                    "This machine".to_owned()
                } else {
                    one_line(app, &machines.name(machine))
                },
                runs_no_work: machines.runs_no_work(machine),
                dormant: daemons.dormant(machine),
                up,
                accounts: daemons.offered(machine).filter(|_| up && held).map(|offer| offer.accounts),
                proxies: daemons.offered(machine).filter(|_| up && held).map(|offer| offer.proxies).unwrap_or_default(),
            }
        })
        .collect()
}
