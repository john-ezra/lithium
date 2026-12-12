//! What the user typed and no daemon has taken, held by the library with no app around it: a stand-in link records what
//! is sent, and what the daemon says is heard as the links would hear it.

use lithium_client::daemons::Daemons;
use lithium_client::inbox::{Inbox, Waker};
use lithium_client::link::{Disconnected, Heard, Listener, Transport};
use lithium_client::machine::{Machine, Machines};
use lithium_client::new_thread::NewThread;
use lithium_client::unsent::DraftOf;
use lithium_protocol::machines::MachinesRequest;
use lithium_protocol::request;
use lithium_protocol::{ClientLine, ClientMessage, Thread, ThreadId, ThreadUpdate};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

const PROJECT: &str = "/work/project";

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

struct Client {
    daemons: Daemons,
    inbox: Inbox,
    sent: Rc<RefCell<Vec<ClientLine>>>,
}

impl Client {
    fn new() -> Self {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let inbox = Inbox::new(Arc::new(Asleep));
        let daemons = Daemons::new(Box::new(Sent(sent.clone())), inbox.clone(), Machines::here_only());
        Self { daemons, inbox, sent }
    }

    fn hear(&mut self, heard: Heard) {
        _ = self.inbox.hear(Machine::HERE, heard);
        while self.daemons.notice(&self.daemons.shows().clone()).is_some() {}
    }
}

#[test]
fn a_thread_starting_as_the_link_drops_is_started_by_the_same_start_asked_again_once_the_link_is_back() {
    let mut client = Client::new();
    client.daemons.open_new_thread(NewThread::named(Some("test".to_owned()), PROJECT.to_owned()));
    client.daemons.type_into(DraftOf::New, "Hello".to_owned());
    client.daemons.start(Machine::HERE, false).unwrap();
    client.hear(Heard::Dropped(Disconnected {
        reason: "the daemon closed the connection".to_owned(),
        retrying: true,
        untried: false,
    }));
    client.hear(Heard::Reconnected);
    let asked = client.sent.borrow().last().map(|line| line.id).unwrap();
    client.hear(Heard::Said(Box::new(lithium_testing::reply(asked, Ok(())))));
    let thread = Box::new(Thread::new(ThreadId(7), "test", PROJECT));
    client.hear(Heard::Said(Box::new(lithium_testing::whole(asked, 1, &ThreadUpdate::Snapshot { thread }))));

    let sent: Vec<ClientMessage> = client.sent.borrow().iter().map(|line| line.message.clone()).collect();
    // Each connection follows the workspace and the group first.
    let [
        ClientMessage::Workspace(_),
        ClientMessage::Group(_),
        start,
        ClientMessage::Workspace(_),
        ClientMessage::Group(_),
        again,
        ClientMessage::Send(request::Send { thread: ThreadId(7), text, .. }),
    ] = &sent[..]
    else {
        panic!("{sent:?}");
    };
    assert!(matches!(start, ClientMessage::Start(request::Start { .. })), "{start:?}");
    assert_eq!(start, again, "the start was sent again by another name");
    assert_eq!(text, "Hello");
    assert!(client.daemons.unsent().draft(DraftOf::New).is_empty(), "the first message is back in the box");
}
