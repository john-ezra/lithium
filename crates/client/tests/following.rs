//! The copy the library holds of a thread, as its streams are heard with no app around it.

use lithium_client::daemons::Daemons;
use lithium_client::drafts::Drafts;
use lithium_client::inbox::{Inbox, Waker};
use lithium_client::link::{Heard, Listener, Opened, Transport};
use lithium_client::machine::{Machine, Machines, ThreadAt};
use lithium_protocol::machines::MachinesRequest;
use lithium_protocol::{
    ClientLine, ClientMessage, DaemonLine, ItemId, ItemKind, RequestId, Thread, ThreadEvent, ThreadId, ThreadUpdate,
    request,
};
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

fn hear(daemons: &mut Daemons, inbox: &Inbox, line: DaemonLine) {
    _ = inbox.hear(Machine::HERE, Heard::Said(Box::new(line)));
    while daemons.next(None).is_some() {}
}

fn said(item: u64, text: &str) -> ThreadUpdate {
    let event =
        ThreadEvent::ItemStarted { item: ItemId(item), kind: ItemKind::AssistantText, text: text.into(), at: None };
    ThreadUpdate::Event { event }
}

/// The quiet fault is a copy that shows what a stream left behind said, over what the daemon holds.
#[test]
fn what_a_left_stream_still_says_changes_nothing_of_the_thread_opened_again() {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let inbox = Inbox::new(Arc::new(Asleep));
    let mut daemons = Daemons::new(Box::new(Sent(sent.clone())), inbox.clone(), Machines::here_only(), Drafts::none());
    sent.borrow_mut().clear();
    let id = ThreadAt::new(Machine::HERE, ThreadId(3));
    let thread = Thread::new(id.id, "test", "/work/project");
    let first = RequestId(1);
    daemons.follow(id, Opened { thread: thread.clone(), stream: first, number: 1 });

    daemons.leave(id);
    daemons.open(id).unwrap();
    let again = sent.borrow().last().unwrap().id;
    hear(&mut daemons, &inbox, lithium_testing::reply(again, Ok(())));
    hear(&mut daemons, &inbox, lithium_testing::whole(again, 1, &ThreadUpdate::Snapshot { thread: Box::new(thread) }));
    hear(&mut daemons, &inbox, lithium_testing::item(first, 2, &said(0, "Said before it was left")));
    hear(&mut daemons, &inbox, lithium_testing::item(again, 2, &said(1, "Said since")));

    let asked: Vec<ClientMessage> = sent.borrow().iter().map(|line| line.message.clone()).collect();
    assert_eq!(
        asked,
        [ClientMessage::LeaveStream(request::LeaveStream { stream: first }), request::Open { thread: id.id }.into()]
    );
    let texts: Vec<String> = daemons.thread(id).unwrap().items.iter().map(|item| item.text.clone()).collect();
    assert_eq!(texts, ["Said since"]);
}
