//! What the user typed and no daemon has taken, held by the library with no app around it: a stand-in link records what
//! is sent, and what the daemon says is heard as the links would hear it.

mod mock;

use lithium_client::link::{Disconnected, Heard};
use lithium_client::machine::Machine;
use lithium_client::new_thread::NewThread;
use lithium_client::unsent::DraftOf;
use lithium_protocol::{ClientMessage, Thread, ThreadId, ThreadUpdate, request};
use mock::Client;

const PROJECT: &str = "/work/project";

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
    let asked = client.last_id();
    client.hear_line(lithium_testing::reply(asked, Ok(())));
    let thread = Box::new(Thread::new(ThreadId(7), "test", PROJECT));
    client.hear_line(lithium_testing::whole(asked, 1, &ThreadUpdate::Snapshot { thread }));

    let sent = client.messages();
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
