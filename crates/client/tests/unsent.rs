//! What the user typed and no daemon has taken, held by the library with no app around it: a stand-in link records what
//! is sent, and what the daemon says is heard as the links would hear it.

use lithium_client::comments::{Comment, MessageContext, QuotedLine, Rows, Sign};
use lithium_client::daemons::Daemons;
use lithium_client::drafts::Drafts;
use lithium_client::inbox::{Inbox, Waker};
use lithium_client::link::{Disconnected, Heard, Listener, Opened, Transport};
use lithium_client::machine::{Machine, Machines, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::unsent::DraftOf;
use lithium_protocol::machines::MachinesRequest;
use lithium_protocol::request;
use lithium_protocol::{ClientLine, ClientMessage, RequestId, SendId, Thread, ThreadId, ThreadUpdate};
use std::cell::RefCell;
use std::path::PathBuf;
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
    fn new(drafts: Drafts) -> Self {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let inbox = Inbox::new(Arc::new(Asleep));
        let daemons = Daemons::new(Box::new(Sent(sent.clone())), inbox.clone(), Machines::here_only(), drafts);
        Self { daemons, inbox, sent }
    }

    fn hear(&mut self, heard: Heard) {
        _ = self.inbox.hear(Machine::HERE, heard);
        while self.daemons.notice(&self.daemons.shows().clone()).is_some() {}
    }
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_thread_starting_as_the_link_drops_is_started_by_the_same_start_asked_again_once_the_link_is_back() {
    let mut client = Client::new(Drafts::none());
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

/// A comment's words, file, and lines are what the agent is told the code is, and they are the user's own work.
#[test]
fn a_threads_draft_and_its_comments_outlast_the_app_until_sent() {
    let folder = Folder(std::env::temp_dir().join(format!("lithium-unsent-{}", std::process::id())));
    let id = ThreadAt::new(Machine::HERE, ThreadId(3));
    let thread = Thread { started_by: Some(SendId::new().unwrap()), ..Thread::new(id.id, "test", PROJECT) };
    let line = QuotedLine { sign: Sign::Added, old: None, new: Some(2), text: "    run();".to_owned() };
    let comment = Comment::new("src/lib.rs", "Changes", Rows { first: 1, last: 1 }, &[line], "Call it once").unwrap();
    let opened = || {
        let mut client = Client::new(Drafts::in_state(&folder.0));
        client.daemons.follow(id, Opened { thread: thread.clone(), stream: RequestId(1), number: 1 });
        client
    };

    let mut first = opened();
    first.daemons.type_into(DraftOf::Thread(id), "Half a thought".to_owned());
    first.daemons.add_comment(DraftOf::Thread(id), comment.clone());
    drop(first);
    let mut again = opened();
    let kept = again.daemons.unsent().draft(DraftOf::Thread(id)).clone();
    again.daemons.send_draft(id, None).unwrap();
    drop(again.daemons);
    let reopened = opened().daemons.unsent().draft(DraftOf::Thread(id)).clone();

    assert_eq!((kept.text.as_str(), &kept.contexts[..]), ("Half a thought", &[MessageContext::Comment(comment)][..]));
    let sent: Vec<ClientMessage> = again.sent.borrow().iter().map(|line| line.message.clone()).collect();
    let [ClientMessage::Workspace(_), ClientMessage::Group(_), ClientMessage::Send(request::Send { text, .. })] =
        &sent[..]
    else {
        panic!("{sent:?}")
    };
    for told in ["Half a thought", "src/lib.rs", "Call it once", "+    run();"] {
        assert!(text.contains(told), "{told:?} is not in what the agent is sent:\n{text}");
    }
    assert!(reopened.is_empty(), "what was sent is back: {reopened:?}");
}
