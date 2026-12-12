use lithium_client::daemons::Daemons;
use lithium_client::drafts::Drafts;
use lithium_client::inbox::{Inbox, Waker};
use lithium_client::link::{Heard, Listener, Transport};
use lithium_client::machine::{Machine, Machines};
use lithium_protocol::machines::MachinesRequest;
use lithium_protocol::{ClientLine, ClientMessage, DaemonLine, RequestId};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

struct Sent(Rc<RefCell<Vec<ClientLine>>>);

impl Transport for Sent {
    fn send(&mut self, _: Machine, line: ClientLine) -> bool {
        self.0.borrow_mut().push(line);
        true
    }

    fn link(&mut self, _: Machine, _: &str) {}

    fn unlink(&mut self, _: Machine) {}

    fn reconnected(&mut self, _: Machine) {}

    fn ask_machines(&mut self, _: u64, _: MachinesRequest) {}
}

struct Asleep;

impl Waker for Asleep {
    fn wake(&self) -> bool {
        true
    }
}

pub struct Client {
    pub daemons: Daemons,
    pub inbox: Inbox,
    pub sent: Rc<RefCell<Vec<ClientLine>>>,
}

impl Client {
    pub fn new(drafts: Drafts) -> Self {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let inbox = Inbox::new(Arc::new(Asleep));
        let daemons = Daemons::new(Box::new(Sent(sent.clone())), inbox.clone(), Machines::here_only(), drafts);
        Self { daemons, inbox, sent }
    }

    pub fn last_id(&self) -> RequestId {
        self.sent.borrow().last().unwrap().id
    }

    pub fn messages(&self) -> Vec<ClientMessage> {
        self.sent.borrow().iter().map(|line| line.message.clone()).collect()
    }

    pub fn hear(&mut self, heard: Heard) {
        _ = self.inbox.hear(Machine::HERE, heard);
        while self.daemons.notice(&self.daemons.shows().clone()).is_some() {}
    }

    pub fn hear_line(&mut self, line: DaemonLine) {
        self.hear(Heard::Said(Box::new(line)));
    }
}
